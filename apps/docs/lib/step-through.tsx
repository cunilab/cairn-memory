'use client';

import { Children, useRef, useState, type ReactNode } from 'react';

/** Pictures that change one step at a time. Without JavaScript it is a plain row that scrolls. */
export function StepThrough({ label, children }: { label: string; children: ReactNode }) {
  const list = useRef<HTMLOListElement>(null);
  const [at, setAt] = useState(0);
  const steps = Children.toArray(children).filter((child) => typeof child === 'object');
  function go(next: number) {
    const item = list.current?.children[next] as HTMLElement | undefined;
    if (!item || !list.current) return;
    list.current.scrollTo({ left: item.offsetLeft - (list.current.children[0] as HTMLElement).offsetLeft });
    setAt(next);
  }
  return (
    <div className="play not-prose" role="group" aria-label={label}>
      <ol ref={list} tabIndex={0} aria-label={label}
        onScrollEnd={({ currentTarget: ol }) => setAt(Math.round(ol.scrollLeft / ((ol.children[0] as HTMLElement).offsetWidth + 24)))}
        onKeyDown={(event) => {
          if (event.key !== 'ArrowRight' && event.key !== 'ArrowLeft') return;
          go(at + (event.key === 'ArrowRight' ? 1 : -1));
          event.preventDefault();
        }}>
        {steps}
      </ol>
      <div className="ctl">
        <span aria-live="polite">Step {at + 1} of {steps.length}</span>
        <button type="button" disabled={at === 0} onClick={() => go(at - 1)}>Back</button>
        <button type="button" disabled={at === steps.length - 1} onClick={() => go(at + 1)}>Next</button>
      </div>
    </div>
  );
}
