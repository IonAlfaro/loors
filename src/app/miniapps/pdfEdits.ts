/** Helpers for applying PDF page edits. */
import type { PDFDocumentProxy } from "pdfjs-dist";

export interface PdfEdit {
  id: number;
  page: number;
  x: number;
  y: number;
  width: number;
  height: number;
  text: string;
  fontSize: number;
  cover: boolean;
}

export async function exportPdf(bytes: Uint8Array, document: PDFDocumentProxy, edits: PdfEdit[]) {
  const { PDFDocument, StandardFonts, rgb, degrees } = await import("pdf-lib");
  const pdf = await PDFDocument.load(bytes);
  const font = await pdf.embedFont(StandardFonts.Helvetica);
  for (const edit of edits) {
    const page = pdf.getPage(edit.page - 1);
    const viewport = (await document.getPage(edit.page)).getViewport({ scale: 1 });
    const a = viewport.convertToPdfPoint(edit.x, edit.y);
    const b = viewport.convertToPdfPoint(edit.x + edit.width, edit.y + edit.height);
    if (edit.cover) page.drawRectangle({
      x: Math.min(a[0], b[0]), y: Math.min(a[1], b[1]),
      width: Math.abs(b[0] - a[0]), height: Math.abs(b[1] - a[1]), color: rgb(1, 1, 1),
    });
    if (!edit.text) continue;
    font.encodeText(edit.text.replace(/\n/g, ""));
    const lines: string[] = [];
    for (const paragraph of edit.text.split("\n")) {
      let line = "";
      for (const word of paragraph.split(/\s+/)) {
        const next = line ? `${line} ${word}` : word;
        if (line && font.widthOfTextAtSize(next, edit.fontSize) > edit.width) { lines.push(line); line = word; }
        else line = next;
      }
      lines.push(line);
    }
    if (lines.length * edit.fontSize * 1.2 > edit.height + 0.5) throw new Error("Text does not fit in the selected area.");
    lines.forEach((line, index) => {
      const point = viewport.convertToPdfPoint(edit.x, edit.y + edit.fontSize * (1 + index * 1.2));
      page.drawText(line, { x: point[0], y: point[1], size: edit.fontSize, font, color: rgb(0, 0, 0), rotate: degrees(page.getRotation().angle) });
    });
  }
  return pdf.save();
}

export function downloadPdf(bytes: Uint8Array, name: string) {
  const url = URL.createObjectURL(new Blob([new Uint8Array(bytes).buffer], { type: "application/pdf" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
