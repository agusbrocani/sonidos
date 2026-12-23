import { expect, test } from "vitest";
import { importUrlError } from "../src/importUrl";

test("acepta videos individuales junto con parámetros que solo identifican la lista", () => {
  const links = [
    "https://www.youtube.com/watch?v=U5HUuekZQlE&list=RDU5HUuekZQlE&start_radio=1",
    "https://youtube.com:443/watch?v=c8zq4kAn_O0",
    "https://m.youtube.com/watch?v=c8zq4kAn_O0",
    "https://music.youtube.com/watch?v=c8zq4kAn_O0",
    "https://www.youtube.com/shorts/eel1OyIfxHM",
    "https://www.youtube.com/live/c8zq4kAn_O0?si=test",
    "https://youtu.be/c8zq4kAn_O0",
  ];
  for (const link of links) expect(importUrlError(link), link).toBeUndefined();
});

test("rechaza colecciones, suplantación de proveedor y enlaces ambiguos", () => {
  const links = [
    "https://www.youtube.com/playlist?list=RDc8zq4kAn_O0",
    "https://www.youtube.com/@channel",
    "https://www.youtube.com/live/",
    "https://www.youtube.com/live/c8zq4kAn_O0/extra",
    "https://example.org/watch?v=c8zq4kAn_O0",
    "https://www.youtube.com/watch?v=c8zq4kAn_O0&v=12345678901",
    "https://www.youtube.com/watch?v=--exec%3Ddir",
    "https://youtube.com.evil.example/watch?v=c8zq4kAn_O0",
    "https://user:password@www.youtube.com/watch?v=c8zq4kAn_O0",
    "https://youtube.com@127.0.0.1/watch?v=c8zq4kAn_O0",
    "https:\\www.youtube.com/watch?v=c8zq4kAn_O0",
    "https://www.youtube.com/extra/../watch?v=c8zq4kAn_O0",
    "https://www.youtube.com:8080/watch?v=c8zq4kAn_O0",
    "http://youtu.be/c8zq4kAn_O0",
    "file:///c:/sound.mp3",
    `https://youtu.be/c8zq4kAn_O0?${"é".repeat(1100)}`,
  ];
  for (const link of links) expect(importUrlError(link), link).toBeTruthy();
});
