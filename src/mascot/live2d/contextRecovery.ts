export function recoverContext(canvas: HTMLCanvasElement, start: (signal: AbortSignal) => void) {
  let controller = new AbortController();
  function lost(event: Event) {
    event.preventDefault();
    controller.abort();
  }
  function restored() {
    controller.abort();
    controller = new AbortController();
    start(controller.signal);
  }
  canvas.addEventListener('webglcontextlost', lost);
  canvas.addEventListener('webglcontextrestored', restored);
  start(controller.signal);
  return () => {
    canvas.removeEventListener('webglcontextlost', lost);
    canvas.removeEventListener('webglcontextrestored', restored);
    controller.abort();
  };
}
