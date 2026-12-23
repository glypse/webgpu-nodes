/**
 * What scripts and tests need to tell the host platform apart. Node-only: nothing in the
 * package's index imports it, so the browser never loads it.
 */

/**
 * `name` as the platform starts it. Windows finds an executable only with its `.exe`
 * extension, and `node_modules/.bin` holds the bare name.
 */
export function executable(name: string, platform: NodeJS.Platform = process.platform): string {
	return platform === "win32" ? `${name}.exe` : name;
}

/** `path` with `/` separators, which Nx and glob patterns take on every platform. */
export function posixPath(path: string): string {
	return path.replaceAll("\\", "/");
}
