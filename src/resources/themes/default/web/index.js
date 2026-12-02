import "./maze.js";

// Initialize Pagefind search if the search element is present on the page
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
});
