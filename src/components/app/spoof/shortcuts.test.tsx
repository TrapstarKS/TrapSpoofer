import { cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { listShortcut, useListShortcuts, useWizardShortcuts, wizardShortcut } from './shortcuts';

const key = (init: Partial<Parameters<typeof wizardShortcut>[0]>) =>
  wizardShortcut({
    key: '',
    altKey: false,
    ctrlKey: false,
    metaKey: false,
    shiftKey: false,
    repeat: false,
    defaultPrevented: false,
    target: document.body,
    ...init,
  });

function Harness({ next, primary }: { next?: () => void; primary?: () => void }) {
  useWizardShortcuts({ next, primary });
  return (
    <div>
      <input aria-label="search" />
      <textarea aria-label="ids" />
    </div>
  );
}

describe('wizard shortcuts', () => {
  afterEach(cleanup);

  it('maps the documented combinations', () => {
    expect(key({ key: 'ArrowRight', altKey: true })).toBe('next');
    expect(key({ key: 'ArrowLeft', altKey: true })).toBe('back');
    expect(key({ key: 'Enter', ctrlKey: true })).toBe('primary');
    expect(key({ key: 'Enter', metaKey: true })).toBe('primary');
    expect(key({ key: '.', ctrlKey: true })).toBe('cancel');
    expect(key({ key: 'Enter' })).toBeNull();
    expect(key({ key: 'ArrowRight' })).toBeNull();
    expect(key({ key: 'Enter', ctrlKey: true, shiftKey: true })).toBeNull();
    expect(key({ key: 'Enter', ctrlKey: true, repeat: true })).toBeNull();
  });

  it('never fires while typing', () => {
    const input = document.createElement('input');
    const editable = document.createElement('div');
    editable.setAttribute('role', 'textbox');
    expect(key({ key: 'Enter', ctrlKey: true, target: input })).toBeNull();
    expect(key({ key: 'ArrowRight', altKey: true, target: editable })).toBeNull();
  });

  it('calls only the handlers the step provides', () => {
    const next = vi.fn();
    const view = render(<Harness next={next} />);
    fireEvent.keyDown(window, { key: 'ArrowRight', altKey: true });
    fireEvent.keyDown(window, { key: 'Enter', ctrlKey: true });
    expect(next).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(view.getByLabelText('search'), { key: 'ArrowRight', altKey: true });
    expect(next).toHaveBeenCalledTimes(1);
  });

  it('stays quiet while a dialog is open', () => {
    const primary = vi.fn();
    render(<Harness primary={primary} />);
    const dialog = document.createElement('div');
    dialog.setAttribute('role', 'dialog');
    document.body.appendChild(dialog);
    fireEvent.keyDown(window, { key: 'Enter', ctrlKey: true });
    dialog.remove();
    fireEvent.keyDown(window, { key: 'Enter', ctrlKey: true });
    expect(primary).toHaveBeenCalledTimes(1);
  });
});

const listKey = (init: Partial<Parameters<typeof listShortcut>[0]>) =>
  listShortcut({
    key: '',
    altKey: false,
    ctrlKey: false,
    metaKey: false,
    shiftKey: false,
    repeat: false,
    defaultPrevented: false,
    target: document.body,
    ...init,
  });

function ListHarness({ search, selectAll }: { search: () => void; selectAll: () => void }) {
  useListShortcuts({ search, selectAll });
  return <input aria-label="filter" />;
}

describe('list shortcuts', () => {
  afterEach(cleanup);

  it('maps slash and select-all outside text fields', () => {
    expect(listKey({ key: '/' })).toBe('search');
    expect(listKey({ key: '/', shiftKey: true })).toBe('search');
    expect(listKey({ key: 'a', ctrlKey: true })).toBe('selectAll');
    expect(listKey({ key: 'A', metaKey: true })).toBe('selectAll');
    expect(listKey({ key: 'a' })).toBeNull();
    expect(listKey({ key: '/', ctrlKey: true })).toBeNull();
    expect(listKey({ key: 'a', ctrlKey: true, shiftKey: true })).toBeNull();
    expect(listKey({ key: '/', target: document.createElement('input') })).toBeNull();
  });

  it('leaves select-all alone inside the search box', () => {
    const search = vi.fn();
    const selectAll = vi.fn();
    const view = render(<ListHarness search={search} selectAll={selectAll} />);
    fireEvent.keyDown(window, { key: '/' });
    fireEvent.keyDown(window, { key: 'a', ctrlKey: true });
    fireEvent.keyDown(view.getByLabelText('filter'), { key: 'a', ctrlKey: true });
    expect(search).toHaveBeenCalledTimes(1);
    expect(selectAll).toHaveBeenCalledTimes(1);
  });
});
