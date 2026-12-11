// SPDX-License-Identifier: AGPL-3.0-or-later
// Print & Print Preview for IronDocuments Web Reader:
//   - Renders requested pages from the exact Rust/WASM `render_page` recording
//     into high-DPI print sheets, OR builds a Large-Print Reflowable Readable
//     sheet for low-vision accessibility.
//   - Populates `#printSheet` styled under `@media print` and supports direct
//     `window.print()` or Pure-Rust print-ready PDF export (`export { to: "pdf" }`).

export function parsePageRange(input, totalPages) {
  const total = Math.max(0, Number(totalPages) || 0);
  if (total === 0) return [];
  const raw = String(input || "").trim().toLowerCase();
  if (!raw || raw === "all") {
    return Array.from({ length: total }, (_, i) => i + 1);
  }
  const pages = new Set();
  for (const part of raw.split(",")) {
    const token = part.trim();
    if (!token) continue;
    if (token.includes("-")) {
      const [aStr, bStr] = token.split("-", 2);
      const a = Math.max(1, Math.min(total, parseInt(aStr, 10) || 1));
      const b = Math.max(1, Math.min(total, parseInt(bStr, 10) || total));
      const start = Math.min(a, b);
      const end = Math.max(a, b);
      for (let p = start; p <= end; p += 1) pages.add(p);
    } else {
      const p = parseInt(token, 10);
      if (Number.isInteger(p) && p >= 1 && p <= total) pages.add(p);
    }
  }
  return Array.from(pages).sort((a, b) => a - b);
}

function replayRecording(ctx, ops, tileCache) {
  for (const op of ops) {
    switch (op.op) {
      case "fill_rect":
        ctx.fillStyle = op.color;
        ctx.fillRect(op.x, op.y, op.w, op.h);
        break;
      case "stroke_rect":
        ctx.strokeStyle = op.color;
        ctx.lineWidth = op.width;
        ctx.strokeRect(op.x, op.y, op.w, op.h);
        break;
      case "fill_path":
      case "stroke_path": {
        if (!op.points || op.points.length < 2) break;
        ctx.beginPath();
        ctx.moveTo(op.points[0][0], op.points[0][1]);
        for (let i = 1; i < op.points.length; i += 1) {
          ctx.lineTo(op.points[i][0], op.points[i][1]);
        }
        if (op.op === "fill_path") {
          ctx.closePath();
          ctx.fillStyle = op.color;
          ctx.fill();
        } else {
          ctx.strokeStyle = op.color;
          ctx.lineWidth = op.width;
          ctx.stroke();
        }
        break;
      }
      case "line":
        ctx.beginPath();
        ctx.moveTo(op.x1, op.y1);
        ctx.lineTo(op.x2, op.y2);
        ctx.strokeStyle = op.color;
        ctx.lineWidth = op.width;
        ctx.stroke();
        break;
      case "fill_circle":
        ctx.beginPath();
        ctx.arc(op.x, op.y, op.r, 0, Math.PI * 2);
        ctx.fillStyle = op.color;
        ctx.fill();
        break;
      case "stroke_circle":
        ctx.beginPath();
        ctx.arc(op.x, op.y, op.r, 0, Math.PI * 2);
        ctx.strokeStyle = op.color;
        ctx.lineWidth = op.width;
        ctx.stroke();
        break;
      case "text":
        ctx.textBaseline = "top";
        ctx.font = `${op.size}px system-ui, sans-serif`;
        ctx.fillStyle = op.color;
        ctx.fillText(op.text, op.x, op.y);
        break;
      case "image": {
        let tile = op.key ? tileCache.get(op.key) : null;
        if (!tile && op.pixels) {
          const binary = atob(op.pixels);
          const bytes = new Uint8ClampedArray(binary.length);
          for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
          if (bytes.length >= op.iw * op.ih * 4) {
            tile = document.createElement("canvas");
            tile.width = op.iw;
            tile.height = op.ih;
            tile.getContext("2d").putImageData(new ImageData(bytes, op.iw, op.ih), 0, 0);
            if (op.key) tileCache.set(op.key, tile);
          }
        }
        if (tile) ctx.drawImage(tile, op.x, op.y, op.w, op.h);
        break;
      }
      case "push_clip":
        ctx.save();
        ctx.beginPath();
        ctx.rect(op.x, op.y, op.w, op.h);
        ctx.clip();
        break;
      case "pop_clip":
        ctx.restore();
        break;
      default:
        break;
    }
  }
}

export class PrintPreview {
  constructor({
    dialogEl,
    pagesInput,
    orientationSelect,
    modeSelect,
    scaleSelect,
    summaryEl,
    previewListEl,
    printSheetEl,
    printBtn,
    pdfBtn,
    closeBtn,
    getReader,
    getMeta,
    actUser,
    status,
    announce,
  }) {
    this.dialogEl = dialogEl;
    this.pagesInput = pagesInput;
    this.orientationSelect = orientationSelect;
    this.modeSelect = modeSelect;
    this.scaleSelect = scaleSelect;
    this.summaryEl = summaryEl;
    this.previewListEl = previewListEl;
    this.printSheetEl = printSheetEl;
    this.printBtn = printBtn;
    this.pdfBtn = pdfBtn;
    this.closeBtn = closeBtn;
    this.getReader = getReader;
    this.getMeta = getMeta;
    this.actUser = actUser;
    this.status = status;
    this.announce = announce;
    this.triggerEl = null;

    this.closeBtn?.addEventListener("click", () => this.close());
    this.dialogEl?.addEventListener("close", () => {
      if (this.triggerEl && typeof this.triggerEl.focus === "function") {
        this.triggerEl.focus();
      }
      this.triggerEl = null;
    });
    for (const el of [this.pagesInput, this.orientationSelect, this.modeSelect, this.scaleSelect]) {
      el?.addEventListener("change", () => this.rebuildPreview());
    }
    this.printBtn?.addEventListener("click", () => this.printNow());
    this.pdfBtn?.addEventListener("click", () => this.downloadPrintPdf());
  }

  open(trigger = document.activeElement) {
    const reader = this.getReader();
    if (!reader || reader.page_count() === 0) {
      if (this.status) this.status.textContent = "Open a document before printing.";
      this.announce?.("Open a document before opening print preview.");
      return false;
    }
    this.triggerEl = trigger;
    if (this.pagesInput) this.pagesInput.value = `1-${reader.page_count()}`;
    this.rebuildPreview();
    if (this.dialogEl && !this.dialogEl.open) this.dialogEl.showModal();
    this.announce?.("Print preview opened.");
    return true;
  }

  close() {
    if (this.dialogEl?.open) this.dialogEl.close();
  }

  rebuildPreview() {
    const reader = this.getReader();
    if (!reader || !this.previewListEl || !this.printSheetEl) return null;
    const total = reader.page_count();
    const pages = parsePageRange(this.pagesInput?.value || "all", total);
    const orientation = this.orientationSelect?.value || "portrait";
    const mode = this.modeSelect?.value || "visual";
    const scalePct = Number(this.scaleSelect?.value || 100) || 100;
    const meta = this.getMeta?.() || { title: "Document", format: "" };

    this.previewListEl.replaceChildren();
    this.printSheetEl.replaceChildren();
    this.printSheetEl.dataset.orientation = orientation;
    this.printSheetEl.dataset.mode = mode;

    if (!pages.length) {
      if (this.summaryEl) this.summaryEl.textContent = `No valid pages in range (document has ${total} page(s)).`;
      return null;
    }

    if (mode === "large-print") {
      const exported = this.actUser("export", { to: "text" });
      const text = exported.content || "(No text extracted)";
      const previewCard = document.createElement("article");
      previewCard.className = "printLargeTextPreview";
      previewCard.style.fontSize = `${Math.round(18 * (scalePct / 100))}px`;
      const heading = document.createElement("h3");
      heading.textContent = `${meta.title || "Untitled"} — Large-Print Reflowable Layout`;
      const body = document.createElement("pre");
      body.className = "printLargeTextBody";
      body.textContent = text;
      previewCard.append(heading, body);
      this.previewListEl.append(previewCard);

      const sheet = previewCard.cloneNode(true);
      sheet.className = "printPage printLargeTextSheet";
      this.printSheetEl.append(sheet);

      const info = { title: meta.title, mode, orientation, scalePct, pages, rendered: 1 };
      window.__lastPrintPreview = info;
      if (this.summaryEl) {
        this.summaryEl.textContent = `${meta.title || "Untitled"} · Large-Print Reflowable (${scalePct}%) · ready to print.`;
      }
      return info;
    }

    const savedPage = reader.page();
    const cssW = orientation === "landscape" ? 792 : 612;
    const cssH = orientation === "landscape" ? 612 : 792;
    const renderDpr = 1.5;
    const tileCache = new Map();

    // Ensure full mask pixel emission for the dedicated print canvases.
    reader.forget_images();
    reader.set_device_pixel_ratio(renderDpr);

    let rendered = 0;
    try {
      for (const pageNum of pages) {
        reader.execute("goto_page", JSON.stringify({ page: pageNum }));
        const ops = JSON.parse(reader.render_page(cssW, cssH, scalePct / 100));

        const figure = document.createElement("figure");
        figure.className = "printThumbCard";
        const canvas = document.createElement("canvas");
        canvas.width = Math.round(cssW * renderDpr);
        canvas.height = Math.round(cssH * renderDpr);
        canvas.className = "printPreviewCanvas";
        canvas.setAttribute("role", "img");
        canvas.setAttribute("aria-label", `Print preview page ${pageNum} of ${total}`);
        const ctx = canvas.getContext("2d");
        ctx.setTransform(renderDpr, 0, 0, renderDpr, 0, 0);
        ctx.fillStyle = "#ffffff";
        ctx.fillRect(0, 0, cssW, cssH);
        replayRecording(ctx, ops, tileCache);

        const caption = document.createElement("figcaption");
        caption.textContent = `Page ${pageNum} of ${total}`;
        figure.append(canvas, caption);
        this.previewListEl.append(figure);

        // Mirror crisp image into `#printSheet` for `@media print`.
        const sheetDiv = document.createElement("div");
        sheetDiv.className = "printPage";
        const img = document.createElement("img");
        img.alt = `Page ${pageNum}`;
        img.src = canvas.toDataURL("image/png");
        sheetDiv.append(img);
        this.printSheetEl.append(sheetDiv);
        rendered += 1;
      }
    } finally {
      reader.execute("goto_page", JSON.stringify({ page: savedPage }));
      reader.forget_images();
      reader.set_device_pixel_ratio(window.devicePixelRatio || 1);
    }

    const info = { title: meta.title, mode, orientation, scalePct, pages, rendered };
    window.__lastPrintPreview = info;
    if (this.summaryEl) {
      this.summaryEl.textContent = `${meta.title || "Untitled"} · ${rendered} sheet${rendered === 1 ? "" : "s"} · ${orientation} · ${scalePct}% scale.`;
    }
    return info;
  }

  printNow() {
    this.rebuildPreview();
    if (typeof window.print === "function") {
      window.print();
    }
    this.announce?.("Sent document to browser print dialog.");
  }

  downloadPrintPdf() {
    const exported = this.actUser("export", { to: "pdf" });
    if (exported.error) {
      if (this.summaryEl) this.summaryEl.textContent = `PDF export failed: ${exported.error}`;
      return;
    }
    const bytes = new Uint8Array(exported.bytes);
    const meta = this.getMeta?.() || { title: "document" };
    const safeName = (meta.title || "document").replace(/[^a-z0-9._-]+/gi, "-").replace(/^-|-$/g, "") || "document";
    const url = URL.createObjectURL(new Blob([bytes], { type: "application/pdf" }));
    const link = Object.assign(document.createElement("a"), { href: url, download: `${safeName}.pdf` });
    try { link.click(); } finally { setTimeout(() => URL.revokeObjectURL(url), 1000); }
    if (this.status) this.status.textContent = `Downloaded print-ready PDF (${bytes.length} bytes).`;
    this.announce?.(`Downloaded print-ready PDF, ${bytes.length} bytes.`);
  }
}
