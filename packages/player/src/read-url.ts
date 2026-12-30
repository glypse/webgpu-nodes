/**
 * The bytes at `url`, as a blob. A `data:` URL is decoded here rather than fetched, since a
 * page's `connect-src` can block fetching one.
 */
export async function readUrl(url: string): Promise<Blob> {
	if (!url.startsWith("data:")) {
		const response = await fetch(url);
		if (!response.ok) throw new Error(`${url} isn't served (HTTP ${String(response.status)}).`);
		return response.blob();
	}
	const comma = url.indexOf(",");
	if (comma < 0) throw new Error("The data: URL has no data after its header.");
	const header = url.slice("data:".length, comma);
	const base64 = header.endsWith(";base64");
	const type = base64 ? header.slice(0, -";base64".length) : header;
	const data = url.slice(comma + 1);
	const bytes = base64
		? Uint8Array.from(atob(data), (c) => c.charCodeAt(0))
		: percentDecode(data);
	return new Blob([bytes], { type });
}

/** The bytes of `text`, its UTF-8 encoding with each `%XX` escape read as the byte it names. */
function percentDecode(text: string): Uint8Array<ArrayBuffer> {
	const input = new TextEncoder().encode(text);
	const out: number[] = [];
	for (let i = 0; i < input.length; i++) {
		const byte = input[i] ?? 0;
		const escape = String.fromCharCode(input[i + 1] ?? 0, input[i + 2] ?? 0);
		if (byte === 0x25 && /^[0-9a-fA-F]{2}$/.test(escape)) {
			out.push(Number.parseInt(escape, 16));
			i += 2;
		} else {
			out.push(byte);
		}
	}
	return Uint8Array.from(out);
}
