export type ShortcutId =
  | 'palette'
  | 'help'
  | 'console'
  | 'sidebar'
  | 'settings'
  | 'nav-1'
  | 'nav-2'
  | 'nav-3'
  | 'nav-4'
  | 'nav-5'
  | 'nav-6';

export interface ShortcutSpec {
  /** `KeyboardEvent.code`, so shortcuts follow the physical key on every keyboard layout. */
  code: string;
  /** Ctrl on Windows and Linux, Cmd on macOS. */
  mod: boolean;
  shift?: boolean;
}

export interface Shortcut extends ShortcutSpec {
  id: ShortcutId;
  /** Also fires while typing in a text field. */
  inInputs: boolean;
}

export const SHORTCUTS: readonly Shortcut[] = [
  { id: 'palette', code: 'KeyK', mod: true, inInputs: true },
  { id: 'help', code: 'Slash', mod: true, inInputs: true },
  { id: 'help', code: 'Slash', mod: false, shift: true, inInputs: false },
  { id: 'console', code: 'Backquote', mod: true, inInputs: true },
  { id: 'sidebar', code: 'KeyB', mod: true, inInputs: false },
  { id: 'settings', code: 'Comma', mod: true, inInputs: true },
  { id: 'nav-1', code: 'Digit1', mod: true, inInputs: true },
  { id: 'nav-2', code: 'Digit2', mod: true, inInputs: true },
  { id: 'nav-3', code: 'Digit3', mod: true, inInputs: true },
  { id: 'nav-4', code: 'Digit4', mod: true, inInputs: true },
  { id: 'nav-5', code: 'Digit5', mod: true, inInputs: true },
  { id: 'nav-6', code: 'Digit6', mod: true, inInputs: true },
];

export function isMacPlatform(): boolean {
  if (typeof navigator === 'undefined') return false;
  return /Mac|iPhone|iPad/i.test(navigator.platform || navigator.userAgent || '');
}

export function isEditableTarget(target: EventTarget | null): boolean {
  if (!target || typeof HTMLElement === 'undefined' || !(target instanceof HTMLElement)) {
    return false;
  }
  if (target.isContentEditable) return true;
  const tag = target.tagName;
  return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT';
}

type KeyInfo = Pick<KeyboardEvent, 'code' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey'>;

export function matchesShortcut(event: KeyInfo, spec: ShortcutSpec, isMac: boolean): boolean {
  if (event.code !== spec.code || event.altKey) return false;
  const mod = isMac ? event.metaKey : event.ctrlKey;
  const otherMod = isMac ? event.ctrlKey : event.metaKey;
  if (otherMod || mod !== spec.mod) return false;
  return event.shiftKey === Boolean(spec.shift);
}

export function resolveShortcut(
  event: KeyInfo,
  isMac: boolean,
  inEditable: boolean,
): ShortcutId | null {
  for (const shortcut of SHORTCUTS) {
    if (inEditable && !shortcut.inInputs) continue;
    if (matchesShortcut(event, shortcut, isMac)) return shortcut.id;
  }
  return null;
}

const KEY_LABELS: Record<string, string> = {
  Slash: '/',
  Backquote: '`',
  Comma: ',',
  Enter: '↵',
  Escape: 'Esc',
  ArrowUp: '↑',
  ArrowDown: '↓',
  ArrowLeft: '←',
  ArrowRight: '→',
  Space: 'Space',
};

export function keyLabel(code: string): string {
  if (code.startsWith('Key')) return code.slice(3);
  if (code.startsWith('Digit')) return code.slice(5);
  return KEY_LABELS[code] ?? code;
}

/** The keys to show for a shortcut, e.g. `['Ctrl', 'K']` or `['⌘', 'K']`. */
export function shortcutKeys(spec: ShortcutSpec, isMac: boolean): string[] {
  const keys: string[] = [];
  if (spec.mod) keys.push(isMac ? '⌘' : 'Ctrl');
  if (spec.shift) keys.push(isMac ? '⇧' : 'Shift');
  keys.push(keyLabel(spec.code));
  return keys;
}

export function shortcutFor(id: ShortcutId): Shortcut | undefined {
  return SHORTCUTS.find((shortcut) => shortcut.id === id);
}
