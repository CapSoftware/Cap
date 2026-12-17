import "server-only";

import { type LookupAddress, lookup } from "node:dns";
import type { IncomingMessage } from "node:http";
import { request } from "node:https";
import { BlockList, isIP, type LookupFunction } from "node:net";

const blocked = new BlockList();
for (const [address, prefix] of [
	["0.0.0.0", 8],
	["10.0.0.0", 8],
	["100.64.0.0", 10],
	["127.0.0.0", 8],
	["169.254.0.0", 16],
	["172.16.0.0", 12],
	["192.0.0.0", 24],
	["192.0.2.0", 24],
	["192.88.99.0", 24],
	["192.168.0.0", 16],
	["198.18.0.0", 15],
	["198.51.100.0", 24],
	["203.0.113.0", 24],
	["224.0.0.0", 4],
	["240.0.0.0", 4],
] as const)
	blocked.addSubnet(address, prefix, "ipv4");
for (const [address, prefix] of [
	["::", 96],
	["64:ff9b::", 96],
	["64:ff9b:1::", 48],
	["100::", 64],
	["2001::", 23],
	["2001:db8::", 32],
	["2002::", 16],
	["fc00::", 7],
	["fe80::", 10],
	["ff00::", 8],
] as const)
	blocked.addSubnet(address, prefix, "ipv6");

const ipv6Groups = (address: string) => {
	let text = address;
	const dotted = /(\d+\.\d+\.\d+\.\d+)$/.exec(text)?.[1];
	if (dotted) {
		const [a = 0, b = 0, c = 0, d = 0] = dotted.split(".").map(Number);
		text = `${text.slice(0, -dotted.length)}${((a << 8) | b).toString(16)}:${((c << 8) | d).toString(16)}`;
	}
	const [head = "", tail] = text.split("::");
	const left = head ? head.split(":") : [];
	const right = tail ? tail.split(":") : [];
	const middle =
		tail === undefined ? [] : Array(8 - left.length - right.length).fill("0");
	return [...left, ...middle, ...right].map((group) =>
		Number.parseInt(group, 16),
	);
};

// IPv4-compatible, IPv4-mapped, NAT64 and 6to4 addresses carry an IPv4 address,
// which must also be public.
const embeddedIpv4 = (address: string) => {
	const groups = ipv6Groups(address);
	const quad = (high = 0, low = 0) =>
		`${high >> 8}.${high & 255}.${low >> 8}.${low & 255}`;
	const zeroHead = groups.slice(0, 5).every((group) => group === 0);
	if (zeroHead && (groups[5] === 0 || groups[5] === 0xffff))
		return quad(groups[6], groups[7]);
	if (
		groups[0] === 0x64 &&
		groups[1] === 0xff9b &&
		groups.slice(2, 6).every((group) => group === 0)
	)
		return quad(groups[6], groups[7]);
	if (groups[0] === 0x2002) return quad(groups[1], groups[2]);
	return null;
};

export const isPublicAddress = (address: string): boolean => {
	const family = isIP(address);
	if (family === 4) return !blocked.check(address, "ipv4");
	if (family !== 6) return false;
	if (blocked.check(address, "ipv6")) return false;
	const embedded = embeddedIpv4(address);
	return embedded === null || !blocked.check(embedded, "ipv4");
};

export const isPublicHttpsUrl = (value: string, maxLength = 2_048) => {
	if (value.length > maxLength) return false;
	try {
		const url = new URL(value);
		return (
			url.protocol === "https:" &&
			(url.port === "" || url.port === "443") &&
			url.username === "" &&
			url.password === "" &&
			isIP(url.hostname.replace(/^\[|\]$/g, "")) === 0 &&
			url.hostname.includes(".")
		);
	} catch {
		return false;
	}
};

export const publicOnlyLookup: LookupFunction = (
	hostname,
	options,
	callback,
) => {
	lookup(hostname, { ...options, all: true }, (error, addresses) => {
		if (error) return callback(error, "", 0);
		const list = addresses as LookupAddress[];
		if (
			list.length === 0 ||
			list.some((entry) => !isPublicAddress(entry.address))
		)
			return callback(
				Object.assign(new Error("Address not allowed"), { code: "EACCES" }),
				"",
				0,
			);
		if (options.all) return callback(null, list as never, 0);
		const [first] = list;
		if (!first) return callback(new Error("No address"), "", 0);
		callback(null, first.address, first.family);
	});
};

export type PublicHttpsResponse = {
	response: IncomingMessage;
	close: () => void;
};

// Connects only to public addresses (checked on the address actually used) and
// never follows redirects. Resolves null unless the server answers 200 within
// the time limit; `close` ends the request and its timer.
export const openPublicHttps = (
	url: string,
	options: { timeoutMs: number; accept: string },
) =>
	new Promise<PublicHttpsResponse | null>((resolve) => {
		if (!isPublicHttpsUrl(url)) return resolve(null);
		let settled = false;
		const close = () => {
			clearTimeout(timer);
			req.destroy();
		};
		const finish = (value: PublicHttpsResponse | null) => {
			if (settled) return;
			settled = true;
			if (!value) close();
			resolve(value);
		};
		const req = request(
			url,
			{
				method: "GET",
				lookup: publicOnlyLookup,
				headers: { Accept: options.accept, "User-Agent": "Cap" },
			},
			(response) => {
				if (response.statusCode !== 200) {
					response.resume();
					return finish(null);
				}
				finish({ response, close });
			},
		);
		const timer = setTimeout(() => {
			req.destroy(new Error("Timed out"));
			finish(null);
		}, options.timeoutMs);
		req.on("error", () => finish(null));
		req.end();
	});

export const readPublicHttpsText = async (
	url: string,
	options: { timeoutMs: number; maxBytes: number; accept: string },
) => {
	const opened = await openPublicHttps(url, options);
	if (!opened) return null;
	const { response, close } = opened;
	return new Promise<string | null>((resolve) => {
		const chunks: Buffer[] = [];
		let size = 0;
		let settled = false;
		const finish = (value: string | null) => {
			if (settled) return;
			settled = true;
			close();
			resolve(value);
		};
		response.on("data", (chunk: Buffer) => {
			size += chunk.length;
			if (size > options.maxBytes) return finish(null);
			chunks.push(chunk);
		});
		response.on("end", () => finish(Buffer.concat(chunks).toString("utf8")));
		response.on("error", () => finish(null));
		response.on("close", () => finish(null));
	});
};
