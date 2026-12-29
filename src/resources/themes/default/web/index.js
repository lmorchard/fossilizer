import "./maze.js";

// A `?q=<term>` query string kicks off a search on load, so a search is
// bookmarkable and shareable.
function querySearchTerm() {
  const term = new URLSearchParams(window.location.search).get("q");
  return term && term.trim() ? term.trim() : null;
}

// Initialize Pagefind search if present
window.addEventListener("DOMContentLoaded", () => {
  const searchEl = document.querySelector("#search");
  if (searchEl && window.PagefindUI) {
    const searchUI = new window.PagefindUI({
      element: "#search",
      showImages: true,
      showSubResults: true,
      highlightParam: "highlight",
      pageSize: 5,
    });

    const term = querySearchTerm();
    if (term) {
      searchUI.triggerSearch(term);
      searchEl.scrollIntoView({ block: "start" });
    }
  }

  // On index.html, auto-load recent days' posts into #recent-posts
  const recentContainer = document.querySelector("#recent-posts");
  if (recentContainer) {
    // In DOM order, the calendar runs chronologically (2016 -> 2026),
    // so the trailing day-pills are the most recent. Take the last 5 active days.
    const allDays = Array.from(document.querySelectorAll(".day-pill"));
    const recentDays = allDays.slice(-5).reverse();
    if (recentDays.length > 0) {
      const labelEl = document.querySelector("#recent-date-label");
      if (labelEl) {
        labelEl.innerHTML = `Past ${recentDays.length} Days &middot; <a href="#timeline">Timeline Archive &darr;</a>`;
      }

      Promise.all(
        recentDays.map((pill) =>
          fetch(pill.href)
            .then((res) => (res.ok ? res.text() : null))
            .then((html) => {
              if (!html) return null;
              const doc = new DOMParser().parseFromString(html, "text/html");
              const dateTitle =
                doc.querySelector(".day-title")?.textContent ||
                pill.querySelector(".day-num")?.textContent;
              const stream = doc.querySelector(".posts-stream");
              return { href: pill.href, date: dateTitle, stream };
            })
            .catch(() => null)
        )
      ).then((results) => {
        recentContainer.innerHTML = "";
        let totalLoaded = 0;
        for (const res of results) {
          if (!res || !res.stream) continue;
          totalLoaded++;
          const daySection = document.createElement("div");
          daySection.className = "recent-day-group";
          daySection.innerHTML = `
            <div class="recent-day-header">
              <h2 class="recent-day-title"><a href="${res.href}">📅 ${res.date}</a></h2>
            </div>
          `;
          daySection.appendChild(res.stream);
          recentContainer.appendChild(daySection);
        }
        if (totalLoaded === 0) {
          recentContainer.innerHTML = `<p class="error">View latest posts in the <a href="#timeline">Timeline Archive &darr;</a></p>`;
        }
      });
    }
  }
});
