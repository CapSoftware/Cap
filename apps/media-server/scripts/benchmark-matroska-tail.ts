import {
	lastBlockTimestamp,
	matroskaEndFromTail,
} from "../src/lib/matroska-tail";

const path = process.argv[2];
if (!path) throw new Error("Pass a local Matroska or WebM file");

const mib = 1024 * 1024;
const cluster = Uint8Array.of(
	0x1f,
	0x43,
	0xb6,
	0x75,
	0x88,
	0xe7,
	0x81,
	10,
	0xa3,
	0x83,
	0x81,
	0,
	5,
);

async function measure<T>(name: string, run: () => T | Promise<T>) {
	const expected = JSON.stringify(await run());
	const samples: number[] = [];
	for (let i = 0; i < 24; i++) {
		const start = performance.now();
		const result = await run();
		const elapsed = performance.now() - start;
		if (JSON.stringify(result) !== expected) throw new Error(name);
		if (i >= 3) samples.push(elapsed);
	}
	samples.sort((a, b) => a - b);
	console.log(name, samples[10].toFixed(4), "ms median", expected);
}

const file = Bun.file(path);
await measure("Local head and tail", () => matroskaEndFromTail(path));
const tail = await file.slice(Math.max(0, file.size - 4 * mib)).bytes();
await measure("Recording tail", () => lastBlockTimestamp(tail));
for (const size of [4, 32]) {
	const data = new Uint8Array(size * mib).fill(0x55);
	await measure(`${size} MiB missing`, () => lastBlockTimestamp(data));
	for (const distance of [mib, 64 * 1024]) {
		data.set(cluster, data.length - distance);
		await measure(`${size} MiB, ${distance / 1024} KiB back`, () =>
			lastBlockTimestamp(data),
		);
	}
}
