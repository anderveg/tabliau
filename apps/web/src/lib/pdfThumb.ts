export interface PdfThumbnailResult {
  pngBytes: Uint8Array;
  pageCount: number;
}

export async function renderPdfThumbnail(
  pdfBytes: Uint8Array,
): Promise<PdfThumbnailResult | null> {
  if (typeof document === 'undefined') return null;
  try {
    const pdfjs = await import('pdfjs-dist');
    if (!pdfjs.GlobalWorkerOptions.workerSrc) {
      pdfjs.GlobalWorkerOptions.workerSrc = new URL(
        'pdfjs-dist/build/pdf.worker.min.mjs',
        import.meta.url,
      ).toString();
    }

    const loadingTask = pdfjs.getDocument({ data: pdfBytes.slice() });
    const doc = await loadingTask.promise;
    const pageCount = doc.numPages;
    const page = await doc.getPage(1);

    const baseViewport = page.getViewport({ scale: 1 });
    const targetWidth = 640;
    const scale = Math.min(2, Math.max(0.5, targetWidth / Math.max(1, baseViewport.width)));
    const viewport = page.getViewport({ scale });

    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.round(viewport.width));
    canvas.height = Math.max(1, Math.round(viewport.height));

    const ctx = canvas.getContext('2d');
    if (!ctx) {
      await loadingTask.destroy();
      return null;
    }

    ctx.fillStyle = '#ffffff';
    ctx.fillRect(0, 0, canvas.width, canvas.height);

    await page.render({ canvas, canvasContext: ctx, viewport }).promise;
    await loadingTask.destroy();

    const blob = await new Promise<Blob | null>((resolve) =>
      canvas.toBlob((b) => resolve(b), 'image/png'),
    );
    if (!blob) return null;

    const pngBytes = new Uint8Array(await blob.arrayBuffer());
    return { pngBytes, pageCount };
  } catch {
    return null;
  }
}
