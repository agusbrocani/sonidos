const kib = 1024;
const mib = 1024 * 1024;

export function formatSize(bytes: number) {
  if (bytes < mib) return `${Math.max(1, Math.round(bytes / kib))} KB`;
  return `${(bytes / mib).toFixed(1)} MB`;
}

export function formatSpeed(bytesPerSecond: number) {
  if (bytesPerSecond < mib) return `${Math.max(0, Math.round(bytesPerSecond / kib))} KB/s`;
  return `${(bytesPerSecond / mib).toFixed(1)} MB/s`;
}
