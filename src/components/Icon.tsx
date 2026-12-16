import type { ReactNode } from "react";

const paths = {
  trash: <><path d="M3 6h18M9 6V4h6v2m4 0-1 14H6L5 6m5 4v6m4-6v6" /></>,
  folder: <path d="M21 18V7a2 2 0 0 0-2-2h-7L9 3H5a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2z" />,
  changeFolder: <><path d="M21 10V7a2 2 0 0 0-2-2h-7L9 3H5a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h3" /><path d="M11 14h10l-2-2m2 7H11l2 2" /></>,
  play: <path fill="currentColor" stroke="none" d="M8 4.7a1 1 0 0 0-1.5.9v12.8a1 1 0 0 0 1.5.9l11-6.4a1 1 0 0 0 0-1.8z" />,
  pause: <><rect x="6" y="4" width="4" height="16" rx="1" fill="currentColor" stroke="none" /><rect x="14" y="4" width="4" height="16" rx="1" fill="currentColor" stroke="none" /></>,
  previous: <><path d="M6 5v14" /><path fill="currentColor" stroke="none" d="m18 5-10 7 10 7z" /></>,
  next: <><path d="M18 5v14" /><path fill="currentColor" stroke="none" d="m6 5 10 7-10 7z" /></>,
  stop: <rect x="5" y="5" width="14" height="14" rx="2" fill="currentColor" stroke="none" />,
  shuffle: <><path d="M3 6h3c4 0 7 12 11 12h4m-4-4 4 4-4 4M3 18h3c1.2 0 2.4-1.2 3.5-3m4.8-6C15.2 7.2 16 6 17 6h4m-4-4 4 4-4 4" /></>,
  more: <><circle cx="5" cy="12" r="1.5" fill="currentColor" stroke="none" /><circle cx="12" cy="12" r="1.5" fill="currentColor" stroke="none" /><circle cx="19" cy="12" r="1.5" fill="currentColor" stroke="none" /></>,
} satisfies Record<string, ReactNode>;

export function Icon({ name, size = 16 }: { name: keyof typeof paths; size?: number }) {
  return <svg aria-hidden="true" width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">{paths[name]}</svg>;
}
