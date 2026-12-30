/** Draws the live frames of the browser, always the newest one. */

import { useCallback, useRef, useState } from "react";

export function useFrameCanvas() {
  const [hasFrame, setHasFrame] = useState(false);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const decoderImgRef = useRef<HTMLImageElement | null>(null);
  const decodingRef = useRef(false);
  const latestFrameUrlRef = useRef<string | null>(null);
  const hasFrameRef = useRef(false);
  const drawFrameToCanvas = useCallback((dataUrl: string) => {
    if (!hasFrameRef.current) {
      hasFrameRef.current = true;
      setHasFrame(true);
    }
    if (decodingRef.current) {
      // Always keep only the newest frame so we never accumulate lag or abort in-flight decodes
      latestFrameUrlRef.current = dataUrl;
      return;
    }
    if (!decoderImgRef.current) {
      decoderImgRef.current = new Image();
    }
    const img = decoderImgRef.current;
    decodingRef.current = true;
    const finish = () => {
      decodingRef.current = false;
      const queued = latestFrameUrlRef.current;
      if (queued) {
        latestFrameUrlRef.current = null;
        drawFrameToCanvas(queued);
      }
    };
    img.onload = () => {
      const canvas = canvasRef.current;
      if (canvas && img.naturalWidth > 0 && img.naturalHeight > 0) {
        if (canvas.width !== img.naturalWidth || canvas.height !== img.naturalHeight) {
          canvas.width = img.naturalWidth;
          canvas.height = img.naturalHeight;
        }
        const ctx = canvas.getContext("2d");
        if (ctx) {
          ctx.drawImage(img, 0, 0);
        }
      }
      finish();
    };
    img.onerror = finish;
    img.src = dataUrl;
  }, []);

  const clearCanvas = useCallback(() => {
    hasFrameRef.current = false;
    latestFrameUrlRef.current = null;
    setHasFrame(false);
    const canvas = canvasRef.current;
    if (canvas) {
      const ctx = canvas.getContext("2d");
      ctx?.clearRect(0, 0, canvas.width, canvas.height);
    }
  }, []);

  return { drawFrameToCanvas, clearCanvas, canvasRef, hasFrame };
}
