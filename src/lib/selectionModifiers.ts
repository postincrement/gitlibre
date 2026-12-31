/** True when the event uses the platform multi-select modifier. */
export function isAdditiveSelectEvent(event: {
  metaKey: boolean;
  ctrlKey: boolean;
}): boolean {
  if (typeof navigator !== "undefined") {
    const mac =
      /Mac|iPhone|iPad|iPod/.test(navigator.platform) ||
      navigator.userAgent.includes("Mac OS");
    if (mac) return event.metaKey;
  }
  return event.ctrlKey;
}
