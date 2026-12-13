import { copyFile } from "node:fs/promises";

// Package the exact same reader served by the site.
await copyFile("../../site-svelte/static/sembr.js", "sembr.js");
await copyFile("../../LICENSE", "LICENSE");
