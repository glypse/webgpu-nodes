// The build's `rm -rf dist`: Windows has no such shell command.
import { rmSync } from "node:fs";
import { join } from "node:path";

rmSync(join(import.meta.dir, "../dist"), { recursive: true, force: true });
