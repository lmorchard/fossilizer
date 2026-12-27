use anyhow::{anyhow, bail, Result};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use url::Url;

static DEFAULT_CONCURRENCY: usize = 4;

/// A stalled server should not hold a worker slot forever, and a slow server
/// should not be mistaken for a dead one on a large file (#51).
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DOWNLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// One client for every download, so connections and TLS sessions are reused
/// instead of rebuilt per task (#51).
static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::ClientBuilder::new()
        .connect_timeout(DOWNLOAD_CONNECT_TIMEOUT)
        .build()
        .expect("failed to build the HTTP client for downloads")
});

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadTask {
    pub url: Url,
    pub destination: PathBuf,
}

impl DownloadTask {
    async fn execute(self) -> Result<DownloadTask> {
        // todo: download with progress narration? https://gist.github.com/giuliano-oliveira/4d11d6b3bb003dba3a1b53f43d81b30d
        let response = CLIENT
            .get(self.url.clone())
            .send()
            .await?
            .error_for_status()?;

        let file_parent_path = self.destination.parent().ok_or(anyhow!("no parent path"))?;
        fs::create_dir_all(file_parent_path)?;

        // Stream the body to disk instead of buffering it in memory (#51).
        let mut file = tokio::fs::File::create(&self.destination).await?;
        let mut stream = response.bytes_stream();
        loop {
            let next = tokio::time::timeout(DOWNLOAD_IDLE_TIMEOUT, stream.next())
                .await
                .map_err(|_| anyhow!("download of {} stalled", self.url))?;
            let Some(chunk) = next else { break };
            file.write_all(&chunk?).await?;
        }
        file.flush().await?;

        Ok(self)
    }
}

pub struct Downloader {
    // todo: make concurrency adjustable during run via channels?
    pub concurrency: usize,
    tasks: Arc<Mutex<VecDeque<DownloadTask>>>,
    new_task_notify: Arc<Notify>,
    queue_closed: Arc<Notify>,
}

impl Default for Downloader {
    fn default() -> Self {
        Self::new(DEFAULT_CONCURRENCY)
    }
}

impl Downloader {
    pub fn new(concurrency: usize) -> Self {
        Self {
            concurrency,
            tasks: Arc::new(Mutex::new(VecDeque::new())),
            new_task_notify: Arc::new(Notify::new()),
            queue_closed: Arc::new(Notify::new()),
        }
    }

    pub fn queue(&self, task: DownloadTask) -> Result<()> {
        let mut tasks = self.tasks.lock().unwrap();
        tasks.push_back(task);
        self.new_task_notify.notify_one();
        Ok(())
    }

    pub fn close(&self) -> Result<()> {
        self.queue_closed.notify_one();
        Ok(())
    }

    pub fn run(&self) -> tokio::task::JoinHandle<anyhow::Result<()>> {
        let concurrency = self.concurrency;
        let tasks = self.tasks.clone();
        let new_task_notify = self.new_task_notify.clone();
        let queue_closed = self.queue_closed.clone();

        tokio::spawn(async move {
            let mut should_exit_when_empty = false;
            let mut failed = 0usize;
            let mut workers = JoinSet::new();
            loop {
                // Check whether it's time to bail out when all known work is done
                {
                    let tasks = tasks.lock().or(Err(anyhow!("failed to lock tasks")))?;
                    if tasks.is_empty() && workers.is_empty() && should_exit_when_empty {
                        trace!("Exiting after last task");
                        break;
                    }
                }

                // Fire up workers for available tasks up to concurrency limit
                loop {
                    let mut tasks = tasks.lock().or(Err(anyhow!("failed to lock tasks")))?;
                    if tasks.is_empty() || workers.len() >= concurrency {
                        trace!(
                            "Not spawning worker - tasks.is_empty = {}; workers.len() = {}",
                            tasks.is_empty(),
                            workers.len()
                        );
                        break;
                    }
                    if let Some(task) = tasks.pop_front() {
                        trace!("Spawning worker for task - tasks.len() = {}; workers.len() = {} - {:?}", tasks.len(), workers.len(), task);
                        workers.spawn(task.execute());
                    }
                }

                // Wait for something important to happen...
                tokio::select! {
                    // todo: report progress via some channel
                    joined = workers.join_next(), if !workers.is_empty() => {
                        match joined {
                            Some(Ok(Ok(_task))) => {
                                trace!("Worker done - workers.len() = {}", workers.len());
                            }
                            // A task returned an error: record it, keep draining
                            // the rest of the queue, and surface it after exit.
                            Some(Ok(Err(e))) => {
                                warn!("download task failed: {e:#}");
                                failed += 1;
                            }
                            Some(Err(join_err)) => {
                                warn!("download worker panicked: {join_err}");
                                failed += 1;
                            }
                            None => {}
                        }
                    }
                    () = new_task_notify.notified() => {
                        trace!("New task queued");
                    }
                    () = queue_closed.notified() => {
                        trace!("Queue closed");
                        should_exit_when_empty = true;
                    }
                }
            }
            if failed > 0 {
                bail!("{failed} download task(s) failed");
            }
            anyhow::Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::prelude::*;
    use std::env;
    use std::path::Path;
    use test_log::test;
    use tokio::time::{sleep, Duration};

    #[test(tokio::test)]
    async fn test_downloadtask_execute_downloads_url() -> Result<()> {
        let base_path = generate_base_path();
        let mut server = mockito::Server::new();
        let (task, mock, expected_data) = generate_download_task(&base_path, &mut server);
        task.clone().execute().await?;
        mock.assert();
        let result_data = fs::read_to_string(task.destination)?;
        assert_eq!(result_data, expected_data);
        fs::remove_dir_all(base_path)?;
        Ok(())
    }

    #[test(tokio::test)]
    async fn test_downloadtasks_producer_consumer() -> Result<()> {
        let base_path = generate_base_path();

        let mut server = mockito::Server::new();

        let task_count = 32;
        let mut test_downloads = Vec::new();
        for _ in 0..task_count {
            test_downloads.push(generate_download_task(&base_path, &mut server));
        }

        let tasks: Vec<DownloadTask> = test_downloads
            .iter()
            .map(|(task, _, _)| task.clone())
            .collect();

        let downloader = Downloader::default();
        let consumer = downloader.run();
        let producer = tokio::spawn(async move {
            for task in tasks {
                trace!("Enqueuing task {:?}", task);
                downloader
                    .queue(task)
                    .or(Err(anyhow!("downloader queue failed")))?;
                random_sleep(50, 200).await;
            }
            downloader
                .close()
                .or(Err(anyhow!("downloader close failed")))?;

            trace!("Consumer done enqueuing tasks");
            anyhow::Ok(())
        });

        let result = tokio::join!(consumer, producer,);
        trace!("Consumer result = {:?}", result.0??);
        trace!("Producer result = {:?}", result.1??);

        for (task, mock, expected_data) in test_downloads {
            mock.assert();
            let result_data = fs::read_to_string(task.destination)?;
            assert_eq!(result_data, expected_data);
        }

        fs::remove_dir_all(base_path)?;

        Ok(())
    }

    #[test(tokio::test)]
    async fn execute_errors_on_non_2xx() -> Result<()> {
        let mut server = mockito::Server::new();
        let m = server.mock("GET", "/nope").with_status(500).create();
        let dir = tempfile::tempdir()?;
        let task = DownloadTask {
            url: Url::parse(&server.url())?.join("/nope")?,
            destination: dir.path().join("out.txt"),
        };
        assert!(task.execute().await.is_err());
        m.assert();
        Ok(())
    }

    #[test(tokio::test)]
    async fn execute_errors_when_destination_unwritable() -> Result<()> {
        let mut server = mockito::Server::new();
        let _m = server
            .mock("GET", "/ok")
            .with_status(200)
            .with_body("data")
            .create();
        // The destination's parent is a FILE, so create_dir_all must fail.
        let dir = tempfile::tempdir()?;
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"x")?;
        let task = DownloadTask {
            url: Url::parse(&server.url())?.join("/ok")?,
            destination: blocker.join("child/out.txt"),
        };
        assert!(task.execute().await.is_err());
        Ok(())
    }

    #[test(tokio::test)]
    async fn execute_streams_a_multi_chunk_body_to_disk() -> Result<()> {
        let chunk = vec![b'x'; 64 * 1024];
        let mut server = mockito::Server::new();
        let m = server
            .mock("GET", "/big")
            .with_status(200)
            .with_chunked_body(move |writer| {
                for _ in 0..16 {
                    writer.write_all(&chunk)?;
                }
                Ok(())
            });
        m.create();

        let dir = tempfile::tempdir()?;
        let destination = dir.path().join("big.bin");
        DownloadTask {
            url: Url::parse(&server.url())?.join("/big")?,
            destination: destination.clone(),
        }
        .execute()
        .await?;

        let written = fs::metadata(&destination)?;
        assert_eq!(written.len(), 16 * 64 * 1024);
        Ok(())
    }

    #[test(tokio::test)]
    async fn run_surfaces_task_failure() -> Result<()> {
        let mut server = mockito::Server::new();
        let m = server.mock("GET", "/fail").with_status(404).create();
        let dir = tempfile::tempdir()?;
        let downloader = Downloader::default();
        let consumer = downloader.run();
        downloader.queue(DownloadTask {
            url: Url::parse(&server.url())?.join("/fail")?,
            destination: dir.path().join("f.txt"),
        })?;
        downloader.close()?;
        let result = consumer.await?; // JoinHandle -> anyhow::Result<()>
        assert!(result.is_err(), "run() should surface the failed download");
        m.assert();
        Ok(())
    }

    async fn random_sleep(min: u64, max: u64) {
        let duration = {
            let mut rng = rand::thread_rng();
            Duration::from_millis(rng.gen_range(min..max))
        };
        sleep(duration).await;
    }

    fn generate_base_path() -> PathBuf {
        let rand_path: u16 = random();
        let base_path = env::temp_dir().join(format!("fossilizer-{rand_path}"));
        base_path
    }

    fn generate_download_task(
        base_path: &Path,
        server: &mut mockito::ServerGuard,
    ) -> (DownloadTask, mockito::Mock, std::string::String) {
        let rand_path: u16 = random();

        let data = format!("task {rand_path} data");

        let url = Url::parse(&server.url())
            .unwrap()
            .join(format!("/task-{rand_path}").as_str())
            .unwrap();

        let destination = base_path.join(format!("tasks/task-{rand_path}.txt"));

        let server_mock = server
            .mock("GET", url.path())
            .with_status(200)
            .with_header("content-type", "text/plain")
            .with_body(data.clone())
            .create();

        let task = DownloadTask { url, destination };

        (task, server_mock, data)
    }
}
