import "./date-selector.js";

class ArchiveNav extends HTMLElement {
  constructor() {
    super();
  }

  connectedCallback() {
  }
}

customElements.define("archive-nav", ArchiveNav);

class ArchiveNavSearch extends HTMLElement {
  constructor() {
    super();
  }
  connectedCallback() {
    const linkTop = document.head.querySelector("link[rel=base]");
    const topUrl = new URL(linkTop.getAttribute("href"), window.location);
    const id = `archive-nav-search-${Date.now()}-${Math.ceil(1000 * Math.random())}`;
    this.setAttribute("id", id);

    if (PagefindUI) {
      const searchUI = new PagefindUI({
        element: `#${this.id}`,
        showImages: true,
        showSubResults: true,
        highlightParam: "highlight",
        pageSize: 3,
        baseUrl: topUrl
      });

      // A `?q=<term>` query string kicks off a search on load, so a search is
      // bookmarkable and shareable.
      const term = new URLSearchParams(window.location.search).get("q");
      if (term && term.trim()) {
        searchUI.triggerSearch(term.trim());
        this.scrollIntoView({ block: "start" });
      }
    }
  }
}

customElements.define("archive-nav-search", ArchiveNavSearch);
