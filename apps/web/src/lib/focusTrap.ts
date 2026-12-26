const FOCUSABLE_SELECTOR =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

export function focusTrap(node: HTMLElement) {
  const prevFocused =
    typeof document !== 'undefined' ? (document.activeElement as HTMLElement | null) : null;

  const getFocusable = (): HTMLElement[] =>
    Array.from(node.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
      (el) => el.offsetParent !== null || el === document.activeElement,
    );

  queueMicrotask(() => {
    const items = getFocusable();
    if (items.length > 0 && !node.contains(document.activeElement)) {
      items[0].focus();
    } else if (!node.contains(document.activeElement)) {
      node.focus();
    }
  });

  function onKeydown(event: KeyboardEvent) {
    if (event.key !== 'Tab') return;
    const items = getFocusable();
    if (items.length === 0) {
      event.preventDefault();
      return;
    }
    const first = items[0];
    const last = items[items.length - 1];
    const active = document.activeElement as HTMLElement | null;
    if (event.shiftKey) {
      if (!active || active === first || !node.contains(active)) {
        event.preventDefault();
        last.focus();
      }
    } else if (!active || active === last || !node.contains(active)) {
      event.preventDefault();
      first.focus();
    }
  }

  node.addEventListener('keydown', onKeydown);
  return () => {
    node.removeEventListener('keydown', onKeydown);
    if (prevFocused && typeof prevFocused.focus === 'function' && prevFocused.isConnected) {
      prevFocused.focus();
    }
  };
}
