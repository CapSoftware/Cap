import "server-only";

import { type LookupAddress, lookup } from "node:dns";
import type { IncomingMessage } from "node:http";
import { request } from "node:https";
import { isIP, type LookupFunction } from "node:net";
import { isPrivateAddress } from "@cap/web-backend/src/S3Buckets/PublicAddress";

export const isPublicAddress = (address: string) => !isPrivateAddress(address);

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
