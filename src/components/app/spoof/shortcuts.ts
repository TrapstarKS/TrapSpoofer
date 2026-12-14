import { useEffect, useRef } from 'react';

export type WizardAction = 'next' | 'back' | 'primary' | 'cancel';

export type WizardShortcutHandlers = Partial<Record<WizardAction, () => void>>;

type KeyInput = Pick<
  KeyboardEvent,
  'key' | 'altKey' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'repeat' | 'defaultPrevented' | 'target'
>;

export function isEditableTarget(target: EventTarget | null): boolean {
  if (typeof HTMLElement === 'undefined' || !(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  const tag = target.tagName;
  return (
    tag === 'INPUT' ||
    tag === 'TEXTAREA' ||
    tag === 'SELECT' ||
    target.getAttribute('role') === 'textbox'
  );
}

/**
 * Alt+←/→ move between steps, Ctrl/⌘+Enter runs the step's main action and
 * Ctrl/⌘+. cancels a running job. Nothing fires while typing.
 */
export function wizardShortcut(event: KeyInput): WizardAction | null {
  if (event.defaultPrevented || event.repeat || isEditableTarget(event.target)) return null;
  const mod = event.ctrlKey || event.metaKey;
  if (mod && !event.altKey && !event.shiftKey) {
    if (event.key === 'Enter') return 'primary';
    if (event.key === '.') return 'cancel';
    return null;
  }
  if (event.altKey && !mod && !event.shiftKey) {
    if (event.key === 'ArrowRight') return 'next';
    if (event.key === 'ArrowLeft') return 'back';
  }
  return null;
}

export type ListAction = 'search' | 'selectAll';

/** "/" jumps to the search box and Ctrl/⌘+A selects the visible rows, outside text fields. */
export function listShortcut(event: KeyInput): ListAction | null {
  if (event.defaultPrevented || event.repeat || isEditableTarget(event.target)) return null;
  const mod = event.ctrlKey || event.metaKey;
  if (event.key === '/' && !mod && !event.altKey) return 'search';
  if (mod && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'a') {
    return 'selectAll';
  }
  return null;
}

function dialogOpen(): boolean {
  return document.querySelector('[role="dialog"], [role="alertdialog"]') !== null;
}

/** Listens on the window; only actions with a handler are consumed. */
export function useShortcuts<A extends string>(
  detect: (event: KeyboardEvent) => A | null,
  handlers: Partial<Record<A, () => void>>,
  enabled = true,
) {
  const latest = useRef(handlers);
  useEffect(() => {
    latest.current = handlers;
  });
  useEffect(() => {
    if (!enabled) return;
    const onKey = (event: KeyboardEvent) => {
      const action = detect(event);
      if (!action) return;
      const handler = latest.current[action];
      if (!handler || dialogOpen()) return;
      event.preventDefault();
      handler();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [detect, enabled]);
}

/** Registers the handlers that the current step supports; missing actions are left alone. */
export function useWizardShortcuts(handlers: WizardShortcutHandlers, enabled = true) {
  useShortcuts(wizardShortcut, handlers, enabled);
}

export function useListShortcuts(
  handlers: Partial<Record<ListAction, () => void>>,
  enabled = true,
) {
  useShortcuts(listShortcut, handlers, enabled);
}

export function isApplePlatform(): boolean {
  if (typeof navigator === 'undefined') return false;
  return /Mac|iPhone|iPad/i.test(navigator.platform || navigator.userAgent || '');
}

/** Visible label of a shortcut, e.g. "Ctrl+Enter" or "⌘ ↵". */
export function shortcutLabel(action: WizardAction): string {
  const mac = isApplePlatform();
  const mod = mac ? '⌘' : 'Ctrl+';
  const alt = mac ? '⌥' : 'Alt+';
  switch (action) {
    case 'primary':
      return `${mod}${mac ? '↵' : 'Enter'}`;
    case 'cancel':
      return `${mod}.`;
    case 'next':
      return `${alt}→`;
    case 'back':
      return `${alt}←`;
  }
}

/** `aria-keyshortcuts` value for Ctrl/⌘ plus `key`. */
export function ariaModShortcut(key: string): string {
  return `${isApplePlatform() ? 'Meta' : 'Control'}+${key}`;
}

/** Value for `aria-keyshortcuts`. */
export function ariaShortcut(action: WizardAction): string {
  const mod = isApplePlatform() ? 'Meta' : 'Control';
  switch (action) {
    case 'primary':
      return `${mod}+Enter`;
    case 'cancel':
      return `${mod}+.`;
    case 'next':
      return 'Alt+ArrowRight';
    case 'back':
      return 'Alt+ArrowLeft';
  }
}
