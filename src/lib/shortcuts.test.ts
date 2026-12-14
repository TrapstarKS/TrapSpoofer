import { describe, expect, it } from 'vitest';

import {
  isEditableTarget,
  keyLabel,
  matchesShortcut,
  resolveShortcut,
  shortcutKeys,
} from './shortcuts';

const key = (
  code: string,
  mods: Partial<Record<'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey', boolean>> = {},
) => ({ code, ctrlKey: false, metaKey: false, shiftKey: false, altKey: false, ...mods });

describe('resolveShortcut', () => {
  it('uses Ctrl on Windows and Cmd on macOS', () => {
    expect(resolveShortcut(key('KeyK', { ctrlKey: true }), false, false)).toBe('palette');
    expect(resolveShortcut(key('KeyK', { metaKey: true }), true, false)).toBe('palette');
    expect(resolveShortcut(key('KeyK', { ctrlKey: true }), true, false)).toBeNull();
    expect(resolveShortcut(key('KeyK', { metaKey: true }), false, false)).toBeNull();
  });

  it('maps digits to pages', () => {
    expect(resolveShortcut(key('Digit1', { ctrlKey: true }), false, false)).toBe('nav-1');
    expect(resolveShortcut(key('Digit6', { ctrlKey: true }), false, true)).toBe('nav-6');
    expect(resolveShortcut(key('Digit7', { ctrlKey: true }), false, false)).toBeNull();
  });

  it('ignores extra modifiers', () => {
    expect(
      resolveShortcut(key('KeyK', { ctrlKey: true, shiftKey: true }), false, false),
    ).toBeNull();
    expect(resolveShortcut(key('KeyK', { ctrlKey: true, altKey: true }), false, false)).toBeNull();
  });

  it('keeps plain-key shortcuts out of text fields', () => {
    expect(resolveShortcut(key('Slash', { shiftKey: true }), false, false)).toBe('help');
    expect(resolveShortcut(key('Slash', { shiftKey: true }), false, true)).toBeNull();
    expect(resolveShortcut(key('KeyB', { ctrlKey: true }), false, true)).toBeNull();
    expect(resolveShortcut(key('KeyK', { ctrlKey: true }), false, true)).toBe('palette');
  });
});

describe('matchesShortcut', () => {
  it('requires the exact shift state', () => {
    const spec = { code: 'Slash', mod: true };
    expect(matchesShortcut(key('Slash', { ctrlKey: true }), spec, false)).toBe(true);
    expect(matchesShortcut(key('Slash', { ctrlKey: true, shiftKey: true }), spec, false)).toBe(
      false,
    );
  });
});

describe('labels', () => {
  it('formats keys for each platform', () => {
    expect(shortcutKeys({ code: 'KeyK', mod: true }, false)).toEqual(['Ctrl', 'K']);
    expect(shortcutKeys({ code: 'KeyK', mod: true }, true)).toEqual(['⌘', 'K']);
    expect(shortcutKeys({ code: 'Slash', mod: false, shift: true }, false)).toEqual(['Shift', '/']);
    expect(keyLabel('Digit5')).toBe('5');
    expect(keyLabel('Backquote')).toBe('`');
    expect(keyLabel('F5')).toBe('F5');
  });
});

describe('isEditableTarget', () => {
  it('detects text fields', () => {
    expect(isEditableTarget(document.createElement('input'))).toBe(true);
    expect(isEditableTarget(document.createElement('textarea'))).toBe(true);
    expect(isEditableTarget(document.createElement('div'))).toBe(false);
    expect(isEditableTarget(null)).toBe(false);
  });
});
