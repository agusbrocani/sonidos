export const maxImportUrlLength = 2048;
const youtubeHosts = new Set(["youtube.com", "www.youtube.com", "m.youtube.com", "music.youtube.com", "youtu.be"]);

export function importUrlError(input: string): string | undefined {
  const value = input.trim();
  if (!value) return "Pegá un enlace de YouTube o Spotify.";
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
  if (url.hostname === "open.spotify.com") {
    return /^\/(?:intl-[a-z]{2}\/)?track\/[a-zA-Z0-9]{22}$/.test(url.pathname) ? undefined : "En Spotify, pegá el enlace de una canción individual.";
  }
  if (!youtubeHosts.has(url.hostname)) return "Solo se admiten enlaces de YouTube y Spotify.";
  const ids = url.hostname === "youtu.be" ? [url.pathname.slice(1)]
    : url.pathname === "/watch" ? url.searchParams.getAll("v")
    : url.pathname.startsWith("/shorts/") ? [url.pathname.slice(8)] : [];
  return ids.length === 1 && /^[a-zA-Z0-9_-]{11}$/.test(ids[0])
    ? undefined : "Pegá el enlace de un video, Short o canción individual de YouTube.";
}
