export const maxImportUrlLength = 2048;
const youtubeHosts = new Set(["youtube.com", "www.youtube.com", "m.youtube.com", "music.youtube.com", "youtu.be"]);

export function importUrlError(input: string): string | undefined {
  const value = input.trim();
  if (!value) return "Pegá un enlace de YouTube.";
  if (new TextEncoder().encode(value).length > maxImportUrlLength || /[\\\s\u0000-\u001f\u007f-\u009f]/.test(value)) return "El enlace es inválido o demasiado largo.";
  const match = /^https:\/\/([a-z\d.:-]+)([^?#]*)/i.exec(value);
  if (!match) return "Pegá un enlace HTTPS válido y sin credenciales.";
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    return "El enlace tiene un formato inválido.";
  }
  if (url.port || url.username || url.password || url.pathname !== match[2]) return "El enlace contiene un puerto o una ruta inválida.";
  if (!youtubeHosts.has(url.hostname)) return "Solo se admiten enlaces de YouTube.";
  const ids = url.hostname === "youtu.be" ? [url.pathname.slice(1)]
    : url.pathname === "/watch" ? url.searchParams.getAll("v")
    : url.pathname.startsWith("/shorts/") ? [url.pathname.slice(8)]
    // A stream that already ended is shared as /live/ID.
    : url.pathname.startsWith("/live/") ? [url.pathname.slice(6)] : [];
  return ids.length === 1 && /^[a-zA-Z0-9_-]{11}$/.test(ids[0])
    ? undefined : "Pegá el enlace de un video, Short o canción individual de YouTube.";
}
