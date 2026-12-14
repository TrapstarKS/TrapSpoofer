import { invoke } from '@tauri-apps/api/core';
import {
  Bot,
  Check,
  ChevronsLeft,
  ClipboardPaste,
  FolderOpen,
  History,
  House,
  Keyboard,
  Languages,
  type LucideIcon,
  Moon,
  ScanSearch,
  Search,
  Settings,
  SlidersHorizontal,
  Sun,
  Terminal,
  UploadCloud,
  UserRound,
  Users,
  WandSparkles,
  Wrench,
} from 'lucide-react';
import {
  type KeyboardEvent,
  type RefObject,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from 'react';

import { useLanguage } from '../../contexts/LanguageContext';
import { useStudioConnectionState } from '../../contexts/StudioConnectionContext';
import { useThemeAccent } from '../../contexts/ThemeContext';
import { rankByQuery } from '../../lib/fuzzy';
import { isMacPlatform, shortcutFor, type ShortcutId, shortcutKeys } from '../../lib/shortcuts';
import { cn } from '../../lib/utils';
import { activateProfile } from '../../services/spoofer';
import { useConfigStore } from '../../stores/configStore';
import { errorText } from '../../utils/errorText';
import { SUPPORTED_LANGUAGES } from '../../utils/i18n';
import { logIsm } from '../../utils/robloxProfiles';
import { goTo, setConsoleOpen, type TabId } from '../app/nav';
import { Dialog, DialogContent, DialogTitle } from '../ui/dialog';
import { KeyCombo } from '../ui/kbd';
import { SETTINGS_SECTIONS, useSettingsNav } from '../views/settings/settingsNav';
import { toggleSidebar, useCommandUi } from './commandStore';

type GroupId = 'navigation' | 'actions' | 'accounts' | 'settings' | 'appearance';

export interface PaletteCommand {
  id: string;
  group: GroupId;
  title: string;
  keywords?: string;
  icon: LucideIcon;
  shortcut?: ShortcutId;
  current?: boolean;
  run: () => unknown;
}

const NAV: { tab: TabId; icon: LucideIcon; shortcut: ShortcutId }[] = [
  { tab: 'home', icon: House, shortcut: 'nav-1' },
  { tab: 'spoof', icon: WandSparkles, shortcut: 'nav-2' },
  { tab: 'accounts', icon: Users, shortcut: 'nav-3' },
  { tab: 'history', icon: History, shortcut: 'nav-4' },
  { tab: 'mcp', icon: Bot, shortcut: 'nav-5' },
  { tab: 'settings', icon: Settings, shortcut: 'nav-6' },
];

const SECTION_ICONS: Record<string, LucideIcon> = {
  general: SlidersHorizontal,
  uploads: UploadCloud,
  advanced: Wrench,
};

const searchText = (command: PaletteCommand) =>
  `${command.title} ${command.keywords ?? ''} ${command.group}`;

function useCommands(): PaletteCommand[] {
  const { t, tf, lang, setLang } = useLanguage();
  const { themeMode, setThemeMode } = useThemeAccent();
  const { studioConnected } = useStudioConnectionState();
  const accounts = useConfigStore((s) => s.config.accounts);
  const selectedUser = useConfigStore((s) => s.config.spoofing.selectedUser);
  const activeTab = useConfigStore((s) => s.config.ui.activeTab);
  const consoleOpen = useConfigStore((s) => s.config.debug.debugMode);

  return useMemo(() => {
    const commands: PaletteCommand[] = NAV.map(({ tab, icon, shortcut }) => ({
      id: `nav:${tab}`,
      group: 'navigation',
      title: tf('shell.palette.goTo', { page: t(`shell.nav.${tab}`) }),
      keywords: tab,
      icon,
      shortcut,
      current: activeTab === tab,
      run: () => goTo(tab),
    }));

    if (studioConnected) {
      commands.push({
        id: 'action:scan',
        group: 'actions',
        title: t('shell.palette.scanStudio'),
        keywords: 'scan studio roblox',
        icon: ScanSearch,
        run: () => {
          goTo('spoof');
          document.dispatchEvent(new CustomEvent('ism-start-scan', { detail: {} }));
        },
      });
    }
    commands.push(
      {
        id: 'action:paste',
        group: 'actions',
        title: t('shell.palette.pasteIds'),
        keywords: 'paste ids manual ghost',
        icon: ClipboardPaste,
        run: () => document.dispatchEvent(new CustomEvent('ism-open-paste-ids')),
      },
      {
        id: 'action:console',
        group: 'actions',
        title: consoleOpen ? t('shell.palette.hideConsole') : t('shell.palette.showConsole'),
        keywords: 'console debug logs',
        icon: Terminal,
        shortcut: 'console',
        run: () => setConsoleOpen(!consoleOpen),
      },
      {
        id: 'action:logs',
        group: 'actions',
        title: t('shell.palette.openLogs'),
        keywords: 'logs folder files',
        icon: FolderOpen,
        run: () => invoke('open_logs_folder'),
      },
      {
        id: 'action:sidebar',
        group: 'actions',
        title: t('shell.palette.toggleSidebar'),
        keywords: 'sidebar menu',
        icon: ChevronsLeft,
        shortcut: 'sidebar',
        run: toggleSidebar,
      },
      {
        id: 'action:shortcuts',
        group: 'actions',
        title: t('shell.palette.shortcuts'),
        keywords: 'keyboard shortcuts keys help',
        icon: Keyboard,
        shortcut: 'help',
        run: () => useCommandUi.getState().setHelpOpen(true),
      },
    );

    for (const account of accounts) {
      const isActive = account.id === selectedUser;
      commands.push({
        id: `account:${account.id}`,
        group: 'accounts',
        title: tf('shell.palette.switchAccount', { name: account.name }),
        keywords: `account profile ${account.name}`,
        icon: UserRound,
        current: isActive,
        run: async () => {
          if (isActive) {
            goTo('accounts');
            return;
          }
          await activateProfile(account.id, null);
          window.ismLog?.('success', tf('profiles.toast.activated', { name: account.name }));
        },
      });
    }
    commands.push({
      id: 'account:manage',
      group: 'accounts',
      title: t('shell.palette.manageAccounts'),
      keywords: 'accounts profiles add',
      icon: Users,
      run: () => goTo('accounts'),
    });

    for (const section of SETTINGS_SECTIONS) {
      commands.push({
        id: `settings:${section}`,
        group: 'settings',
        title: tf('shell.palette.settingsSection', { section: t(`prefs.nav.${section}`) }),
        keywords: `settings preferences ${section}`,
        icon: SECTION_ICONS[section] ?? Settings,
        run: () => {
          useSettingsNav.getState().setSection(section);
          goTo('settings');
        },
      });
    }

    commands.push({
      id: 'appearance:theme',
      group: 'appearance',
      title: themeMode === 'dark' ? t('shell.palette.lightTheme') : t('shell.palette.darkTheme'),
      keywords: 'theme dark light mode',
      icon: themeMode === 'dark' ? Sun : Moon,
      run: () => setThemeMode(themeMode === 'dark' ? 'light' : 'dark'),
    });
    for (const language of SUPPORTED_LANGUAGES) {
      if (language.code === lang) continue;
      commands.push({
        id: `appearance:lang:${language.code}`,
        group: 'appearance',
        title: tf('shell.palette.language', { language: language.label }),
        keywords: `language ${language.code}`,
        icon: Languages,
        run: () => setLang(language.code),
      });
    }

    return commands;
  }, [
    t,
    tf,
    lang,
    setLang,
    themeMode,
    setThemeMode,
    studioConnected,
    accounts,
    selectedUser,
    activeTab,
    consoleOpen,
  ]);
}

function PaletteBody({
  inputRef,
  onClose,
}: {
  inputRef: RefObject<HTMLInputElement | null>;
  onClose: () => void;
}) {
  const { t } = useLanguage();
  const commands = useCommands();
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const listRef = useRef<HTMLDivElement>(null);
  const listId = useId();
  const isMac = useMemo(() => isMacPlatform(), []);

  const results = useMemo(() => rankByQuery(commands, query, searchText), [commands, query]);
  const activeIndex = Math.min(active, Math.max(results.length - 1, 0));
  const showGroups = query.trim() === '';

  useEffect(() => {
    const element = listRef.current?.querySelector<HTMLElement>(`[data-index="${activeIndex}"]`);
    element?.scrollIntoView?.({ block: 'nearest' });
  }, [activeIndex, results]);

  const run = (command: PaletteCommand | undefined) => {
    if (!command) return;
    onClose();
    void Promise.resolve()
      .then(() => command.run())
      .catch((error: unknown) => {
        logIsm('error', `${t('shell.palette.failed')} ${errorText(error)}`, true);
      });
  };

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    const count = results.length;
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      if (count > 0) setActive((activeIndex + 1) % count);
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      if (count > 0) setActive((activeIndex - 1 + count) % count);
    } else if (event.key === 'Home' && event.ctrlKey) {
      event.preventDefault();
      setActive(0);
    } else if (event.key === 'End' && event.ctrlKey) {
      event.preventDefault();
      setActive(Math.max(count - 1, 0));
    } else if (event.key === 'Enter') {
      event.preventDefault();
      run(results[activeIndex]);
    }
  };

  const optionId = (index: number) => `${listId}-option-${index}`;

  return (
    <>
      <div className="flex items-center gap-2.5 border-b border-border-subtle px-3.5">
        <Search size={16} className="shrink-0 text-text-muted" />
        <input
          ref={inputRef}
          role="combobox"
          aria-expanded
          aria-controls={listId}
          aria-autocomplete="list"
          aria-activedescendant={results.length > 0 ? optionId(activeIndex) : undefined}
          aria-label={t('shell.palette.title')}
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            setActive(0);
          }}
          onKeyDown={onKeyDown}
          placeholder={t('shell.palette.placeholder')}
          spellCheck={false}
          autoComplete="off"
          className="h-12 min-w-0 flex-1 bg-transparent text-[14px] text-text-primary outline-none placeholder:text-text-muted/70"
        />
        <KeyCombo keys={['Esc']} />
      </div>

      <div
        ref={listRef}
        id={listId}
        role="listbox"
        aria-label={t('shell.palette.title')}
        className="max-h-[min(60vh,420px)] overflow-y-auto p-1.5"
      >
        {results.length === 0 ? (
          <p className="px-3 py-8 text-center text-[13px] text-text-muted">
            {t('shell.palette.empty')}
          </p>
        ) : (
          results.map((command, index) => {
            const Icon = command.icon;
            const selected = index === activeIndex;
            const shortcut = command.shortcut ? shortcutFor(command.shortcut) : undefined;
            const header =
              showGroups && (index === 0 || results[index - 1].group !== command.group);
            return (
              <div key={command.id}>
                {header && (
                  <p
                    role="presentation"
                    className="px-2.5 pt-2.5 pb-1 text-[10.5px] font-semibold tracking-wider text-text-muted/80 uppercase"
                  >
                    {t(`shell.palette.groups.${command.group}`)}
                  </p>
                )}
                <div
                  id={optionId(index)}
                  role="option"
                  aria-selected={selected}
                  data-index={index}
                  onMouseMove={() => {
                    if (!selected) setActive(index);
                  }}
                  onClick={() => run(command)}
                  className={cn(
                    'flex h-9 cursor-pointer items-center gap-2.5 rounded-lg px-2.5 text-[13px]',
                    selected
                      ? 'bg-bg-elevated text-text-primary'
                      : 'text-text-secondary hover:text-text-primary',
                  )}
                >
                  <Icon
                    size={15}
                    className={cn('shrink-0', selected ? 'text-brand' : 'text-text-muted')}
                  />
                  <span className="min-w-0 flex-1 truncate">{command.title}</span>
                  {command.current && <Check size={14} className="shrink-0 text-brand" />}
                  {!showGroups && (
                    <span className="shrink-0 text-[11px] text-text-muted">
                      {t(`shell.palette.groups.${command.group}`)}
                    </span>
                  )}
                  {shortcut && <KeyCombo keys={shortcutKeys(shortcut, isMac)} />}
                </div>
              </div>
            );
          })
        )}
      </div>

      <div className="flex items-center gap-4 border-t border-border-subtle bg-bg-base/40 px-3.5 py-2 text-[11px] text-text-muted">
        <span className="flex items-center gap-1.5">
          <KeyCombo keys={['↑', '↓']} />
          {t('shell.palette.hintNavigate')}
        </span>
        <span className="flex items-center gap-1.5">
          <KeyCombo keys={['↵']} />
          {t('shell.palette.hintRun')}
        </span>
        <span className="ml-auto flex items-center gap-1.5">
          <KeyCombo keys={shortcutKeys({ code: 'KeyK', mod: true }, isMac)} />
          {t('shell.palette.hintToggle')}
        </span>
      </div>
    </>
  );
}

/** Keyboard-first launcher for pages, accounts, settings and common actions. */
export default function CommandPalette() {
  const { t } = useLanguage();
  const open = useCommandUi((s) => s.paletteOpen);
  const setOpen = useCommandUi((s) => s.setPaletteOpen);
  const inputRef = useRef<HTMLInputElement>(null);

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogContent
        showCloseButton={false}
        initialFocus={inputRef}
        className="top-[14%] gap-0 overflow-hidden border border-border-subtle bg-bg-surface p-0 shadow-2xl translate-y-0 sm:max-w-xl"
      >
        <DialogTitle className="sr-only">{t('shell.palette.title')}</DialogTitle>
        <PaletteBody inputRef={inputRef} onClose={() => setOpen(false)} />
      </DialogContent>
    </Dialog>
  );
}
