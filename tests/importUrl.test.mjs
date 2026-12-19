import assert from "node:assert/strict";
import test from "node:test";
import { importUrlError } from "../src/importUrl.ts";

test("acepta videos individuales junto con parámetros que solo identifican la lista", () => {
  const links = [
    "https://www.youtube.com/watch?v=c8zq4kAn_O0&list=RDc8zq4kAn_O0&index=1",
    "https://youtube.com:443/watch?v=c8zq4kAn_O0",
    "https://m.youtube.com/watch?v=c8zq4kAn_O0",
    "https://music.youtube.com/watch?v=c8zq4kAn_O0",
    "https://www.youtube.com/shorts/c8zq4kAn_O0",
    "https://youtu.be/c8zq4kAn_O0",
    "https://open.spotify.com/track/11dFghVXANMlKmJXsNCbNl?si=test",
    "https://open.spotify.com/intl-es/track/11dFghVXANMlKmJXsNCbNl",
  ];
  for (const link of links) assert.equal(importUrlError(link), undefined, link);
});

test("rechaza colecciones, suplantación de proveedor y enlaces ambiguos", () => {
  const links = [
    "https://www.youtube.com/playlist?list=RDc8zq4kAn_O0",
    "https://www.youtube.com/@channel",
    "https://www.youtube.com/live/c8zq4kAn_O0",
    "https://open.spotify.com/album/11dFghVXANMlKmJXsNCbNl",
    "https://open.spotify.com/playlist/11dFghVXANMlKmJXsNCbNl",
    "https://open.spotify.com//track/11dFghVXANMlKmJXsNCbNl",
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
  for (const link of links) assert.ok(importUrlError(link), link);
});
