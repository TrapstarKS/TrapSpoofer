import { useMemo } from 'react';

import { useLanguage } from '../../contexts/LanguageContext';
import { isMacPlatform, keyLabel, shortcutKeys, type ShortcutSpec } from '../../lib/shortcuts';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '../ui/dialog';
import { KeyCombo } from '../ui/kbd';
import { useCommandUi } from './commandStore';

type Row = { label: string; keys: string[] };

const mod = (code: string, shift = false): ShortcutSpec => ({ code, mod: true, shift });

/** Overlay that lists every keyboard shortcut in the app. */
export default function ShortcutHelp() {
  const { t } = useLanguage();
  const open = useCommandUi((s) => s.helpOpen);
  const setOpen = useCommandUi((s) => s.setHelpOpen);
  const isMac = useMemo(() => isMacPlatform(), []);

  const sections: { title: string; rows: Row[] }[] = [
    {
      title: t('shell.shortcuts.general'),
      rows: [
        { label: t('shell.shortcuts.openPalette'), keys: shortcutKeys(mod('KeyK'), isMac) },
        { label: t('shell.shortcuts.showHelp'), keys: shortcutKeys(mod('Slash'), isMac) },
        { label: t('shell.shortcuts.toggleConsole'), keys: shortcutKeys(mod('Backquote'), isMac) },
        { label: t('shell.shortcuts.toggleSidebar'), keys: shortcutKeys(mod('KeyB'), isMac) },
        { label: t('shell.shortcuts.openSettings'), keys: shortcutKeys(mod('Comma'), isMac) },
      ],
    },
    {
      title: t('shell.shortcuts.navigation'),
      rows: (['home', 'spoof', 'accounts', 'history', 'mcp', 'settings'] as const).map(
        (tab, index) => ({
          label: t(`shell.nav.${tab}`),
          keys: shortcutKeys(mod(`Digit${index + 1}`), isMac),
        }),
      ),
    },
    {
      title: t('shell.shortcuts.palette'),
      rows: [
        {
          label: t('shell.shortcuts.moveSelection'),
          keys: [keyLabel('ArrowUp'), keyLabel('ArrowDown')],
        },
        { label: t('shell.shortcuts.runCommand'), keys: [keyLabel('Enter')] },
        { label: t('shell.shortcuts.close'), keys: [keyLabel('Escape')] },
      ],
    },
    {
      title: t('shell.shortcuts.tree'),
      rows: [
        { label: t('shell.shortcuts.treeOpen'), keys: [keyLabel('Enter')] },
        { label: t('shell.shortcuts.treeSelect'), keys: [keyLabel('Space')] },
        {
          label: t('shell.shortcuts.treeExpand'),
          keys: [keyLabel('ArrowLeft'), keyLabel('ArrowRight')],
        },
        { label: t('shell.shortcuts.treeDrag'), keys: [t('shell.shortcuts.drag')] },
      ],
    },
  ];

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogContent className="border border-border-subtle bg-bg-surface sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle>{t('shell.shortcuts.title')}</DialogTitle>
          <DialogDescription>{t('shell.shortcuts.description')}</DialogDescription>
        </DialogHeader>
        <div className="grid max-h-[65vh] gap-x-8 gap-y-5 overflow-y-auto pr-1 sm:grid-cols-2">
          {sections.map((section) => (
            <section key={section.title} className="flex flex-col gap-1.5">
              <h3 className="text-[10.5px] font-semibold tracking-wider text-text-muted uppercase">
                {section.title}
              </h3>
              <dl className="flex flex-col">
                {section.rows.map((row) => (
                  <div
                    key={row.label}
                    className="flex items-center justify-between gap-3 border-b border-border-subtle/50 py-1.5 last:border-b-0"
                  >
                    <dt className="min-w-0 text-[12.5px] text-text-secondary">{row.label}</dt>
                    <dd>
                      <KeyCombo keys={row.keys} />
                    </dd>
                  </div>
                ))}
              </dl>
            </section>
          ))}
        </div>
      </DialogContent>
    </Dialog>
  );
}
