import type { ReactNode } from 'react';

import { cn } from '@/lib/utils';

function Kbd({ className, children }: { className?: string; children: ReactNode }) {
  return (
    <kbd
      data-slot="kbd"
      className={cn(
        'inline-flex h-5 min-w-5 items-center justify-center rounded border border-border-subtle bg-bg-base px-1 font-sans text-[10.5px] font-medium text-text-muted shadow-[inset_0_-1px_0_0_var(--border-subtle)]',
        className,
      )}
    >
      {children}
    </kbd>
  );
}

function KeyCombo({ keys, className }: { keys: readonly string[]; className?: string }) {
  return (
    <span className={cn('inline-flex shrink-0 items-center gap-0.5', className)}>
      {keys.map((key, index) => (
        <Kbd key={`${key}-${index}`}>{key}</Kbd>
      ))}
    </span>
  );
}

export { Kbd, KeyCombo };
