import type { ImportProgress } from "./api/tauri";
import { formatSize, formatSpeed } from "./byteSize";

/** Describes a download in progress, such as "42 % · 1.8 MB de 4.3 MB · 2.1 MB/s". */
export function transferDetail(progress: ImportProgress | undefined) {
  if (!progress || progress.received == null) return undefined;
  const parts: string[] = [];
  if (progress.fraction != null) parts.push(`${Math.floor(Math.min(1, Math.max(0, progress.fraction)) * 100)} %`);
  parts.push(progress.total ? `${formatSize(progress.received)} de ${formatSize(progress.total)}` : formatSize(progress.received));
  if (progress.speed != null) parts.push(formatSpeed(progress.speed));
  return parts.join(" · ");
}
