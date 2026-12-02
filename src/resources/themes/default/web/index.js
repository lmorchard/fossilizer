import "./maze.js";

// Initialize Pagefind search if present
window.addEventListener("DOMContentLoaded", () => {
  const searchEl = document.querySelector("#search");
  if (searchEl && window.PagefindUI) {
    new window.PagefindUI({
      element: "#search",
      showImages: true,
      showSubResults: true,
      highlightParam: "highlight",
      pageSize: 5,
    });
  }

  // On index.html, auto-load the latest day's posts into #recent-posts
  const recentContainer = document.querySelector("#recent-posts");
  if (recentContainer) {
    // In DOM order, the calendar runs chronologically (2016 -> 2026),
    // so the last day-pill in the DOM tree is the latest recorded day.
    const allDays = Array.from(document.querySelectorAll(".day-pill"));
    const latestDay = allDays[allDays.length - 1];
    if (latestDay) {
      const labelEl = document.querySelector("#recent-date-label");
      const rawHref = latestDay.getAttribute("href") || "";
      const dayDate = rawHref.replace(/\.html$/, "").replace(/^\.\//, "");
      if (labelEl) {
        labelEl.innerHTML = `<a href="${latestDay.href}">${dayDate}</a> &middot; <a href="#timeline">Archive &darr;</a>`;
      }
      fetch(latestDay.href)
        .then((res) => {
          if (!res.ok) throw new Error(`HTTP ${res.status}`);
          return res.text();
        })
        .then((html) => {
          const doc = new DOMParser().parseFromString(html, "text/html");
          const stream = doc.querySelector(".posts-stream");
          if (stream) {
            recentContainer.innerHTML = "";
            recentContainer.appendChild(stream);
          }
        })
        .catch(() => {
          recentContainer.innerHTML = `<p class="error">View latest posts for <a href="${latestDay.href}">${dayDate} &rarr;</a></p>`;
        });
    }
  }
});
