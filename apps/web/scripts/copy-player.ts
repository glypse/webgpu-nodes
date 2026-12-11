/**
 * Copies the inline player (`player:build-inline`) into `static/player/`, so the editor's export
 * can fetch it from `/player/` in dev and in the build.
 */
import { cp, rm } from "node:fs/promises";
import { join } from "node:path";

const WEB = join(import.meta.dir, "..");
const INLINE = join(WEB, "../../packages/player/inline");
const TARGET = join(WEB, "static/player");

await rm(TARGET, { recursive: true, force: true });
await cp(INLINE, TARGET, { recursive: true });
console.log(`Copied the inline player to ${TARGET}`);
