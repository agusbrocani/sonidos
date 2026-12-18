import type { Sound } from "./types";

export type SortField = "name" | "category" | "duration" | "addedAt" | "playCount";
export type SoundSort = { field: SortField; direction: "ascending" | "descending" } | null;

const collator = new Intl.Collator("es", { sensitivity: "base", numeric: true });
const invalidCharacters = /[<>:"/\\|?*\u0000-\u001f]/u;
const reservedName = /^(?:CON|PRN|AUX|NUL|(?:COM|LPT)[1-9¹²³]) *(?:\.|$)/iu;

export function displayPath(path: string) {
  return path.replace(/^\\\\\?\\UNC\\/i, "\\\\").replace(/^\\\\\?\\/, "").replaceAll("\\", "/");
}

export function displayWarning(message: string) {
  return message.replace(/\\\\\?\\UNC\\/gi, "//").replace(/\\\\\?\\/g, "").replaceAll("\\", "/");
}

export function nameError(name: string, maxLength = 255) {
  if (/^\p{White_Space}*$/u.test(name)) return "Ingresá un nombre.";
  if (name.length > maxLength) return `Usá hasta ${maxLength} caracteres.`;
  if (invalidCharacters.test(name)) return 'Quitá los caracteres reservados por Windows < > : " / \\ | ? * y los caracteres de control.';
  if (/^\p{White_Space}|\p{White_Space}$|\.$/u.test(name)) return "Quitá los espacios de los extremos y el punto final.";
  if (reservedName.test(name)) return "Ese nombre está reservado por Windows.";
  return undefined;
}

export function sortSounds(sounds: Sound[], sort: SoundSort) {
  if (!sort) return sounds;
  const compare = (a: Sound, b: Sound) => {
    if (sort.field === "duration") return a.durationMs - b.durationMs;
    if (sort.field === "addedAt") return (a.addedAtMs ?? 0) - (b.addedAtMs ?? 0);
    if (sort.field === "playCount") return a.playCount - b.playCount;
    if (sort.field === "category") return collator.compare(a.categoryPath || "Raíz", b.categoryPath || "Raíz");
    return collator.compare(a.name, b.name);
  };
  const direction = sort.direction === "ascending" ? 1 : -1;
  return [...sounds].sort((a, b) =>
    direction * compare(a, b) || collator.compare(a.relativePath, b.relativePath) || a.id.localeCompare(b.id));
}
