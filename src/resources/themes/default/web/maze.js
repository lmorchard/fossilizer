    const DEFAULTS = {
      cell: 24,
      lineWidth: 1,
      tileCells: 64,
      seed: null,
    };

    class MazeBackground {
      constructor(options = {}) {
        this.opts = { ...DEFAULTS, ...options };
        this.seed = (Math.random() * 0xffffffff) | 0;
      }

      cellAt(col, row) {
        let h = (Math.imul(col | 0, 0x1f1f1f1f) ^ Math.imul(row | 0, 0x27220a95)) ^ this.seed;
        h = Math.imul(h ^ (h >>> 15), 0x2c1b3c6d);
        h = Math.imul(h ^ (h >>> 12), 0x297a2d39);
        h ^= h >>> 15;
        return (h & 1) === 1;
      }

      resolveInk() {
        const probe = document.createElement("div");
        probe.style.color = "var(--theme-pattern-ink)";
        probe.style.display = "none";
        document.documentElement.appendChild(probe);
        const ink = getComputedStyle(probe).color;
        probe.remove();
        return ink;
      }

      buildTileUri(ink) {
        const { cell, lineWidth, tileCells } = this.opts;
        const px = tileCells * cell;
        const d = [];
        for (let row = 0; row < tileCells; row++) {
          for (let col = 0; col < tileCells; col++) {
            const x = col * cell;
            const y = row * cell;
            d.push(
              this.cellAt(col, row)
                ? `M${x} ${y}l${cell} ${cell}`
                : `M${x} ${y + cell}l${cell} -${cell}`
            );
          }
        }
        const svg =
          `<svg xmlns="http://www.w3.org/2000/svg" width="${px}" height="${px}">` +
          `<path fill="none" stroke="${ink}" stroke-width="${lineWidth}" d="${d.join("")}"/>` +
          `</svg>`;
        return { uri: `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`, px };
      }

      render() {
        const ink = this.resolveInk();
        const { uri, px } = this.buildTileUri(ink);
        const root = document.documentElement;
        root.style.setProperty("--maze-image", `url("${uri}")`);
        root.style.setProperty("--maze-tile", `${px}px`);
      }

      install() {
        this.render();
        document.documentElement.classList.add("maze-ready");
      }
    }

    const maze = new MazeBackground();
    maze.install();

    // Close open outpost menus on click outside or Escape
    document.addEventListener("click", (e) => {
      document.querySelectorAll("details.outpost-menu[open]").forEach((menu) => {
        if (!menu.contains(e.target)) {
          menu.removeAttribute("open");
        }
      });
    });
    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape") {
        document.querySelectorAll("details.outpost-menu[open]").forEach((menu) => {
          menu.removeAttribute("open");
        });
      }
    });
