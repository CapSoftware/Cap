// TODO: port this all to Effect

import { createHash, timingSafeEqual } from "node:crypto";
import { serverEnv } from "@cap/env";

const ALGORITHM = { name: "AES-GCM", length: 256 };
const IV_LENGTH = 12;
const SALT_LENGTH = 16;
// Coolify 4.3.1+ generates SERVICE_HEX_32 values as 16 bytes; keys made
// before that, and by `openssl rand -hex 32`, are 32 bytes.
const KEY_LENGTHS = [16, 32];
const ITERATIONS = 100000;

let warnedShortKey = false;

const ENCRYPTION_KEY = () => {
	const key = serverEnv().DATABASE_ENCRYPTION_KEY;
	if (!key) return;

	try {
		const keyBuffer = Buffer.from(key, "hex");
		if (!KEY_LENGTHS.includes(keyBuffer.length)) {
			throw new Error(
				"Encryption key must be 16 or 32 bytes (32 or 64 hex characters)",
			);
		}
	} catch (error: unknown) {
		if (error instanceof Error) {
			throw new Error(`Invalid encryption key format: ${error.message}`);
		}
		throw new Error("Invalid encryption key format");
	}

	if (!warnedShortKey && Buffer.from(key, "hex").length === 16) {
		warnedShortKey = true;
		console.warn(
			"DATABASE_ENCRYPTION_KEY is 16 bytes. New installs should use a 32 byte key (64 hex characters, e.g. from `openssl rand -hex 32`). Changing the key of an existing install makes values encrypted with the current key unreadable.",
		);
	}

	return key;
};

async function deriveKey(salt: BufferSource): Promise<CryptoKey> {
	const key = ENCRYPTION_KEY();
	if (!key) throw new Error("Encryption key is not available");

	const keyBuffer = Buffer.from(key, "hex");

	const keyMaterial = await crypto.subtle.importKey(
		"raw",
		keyBuffer,
		"PBKDF2",
		false,
		["deriveKey"],
	);

	return crypto.subtle.deriveKey(
		{
			name: "PBKDF2",
			salt,
			iterations: ITERATIONS,
			hash: "SHA-256",
		},
		keyMaterial,
		ALGORITHM,
		false,
		["encrypt", "decrypt"],
	);
}

export async function encrypt(text: string): Promise<string> {
	if (!text) {
		throw new Error("Cannot encrypt empty or null text");
	}

	try {
		const salt = crypto.getRandomValues(new Uint8Array(SALT_LENGTH));
		const iv = crypto.getRandomValues(new Uint8Array(IV_LENGTH));
		const key = await deriveKey(salt);

		const encoded = new TextEncoder().encode(text);
		const encrypted = await crypto.subtle.encrypt(
			{
				name: ALGORITHM.name,
				iv,
			},
			key,
			encoded,
		);

		const result = Buffer.concat([
			Buffer.from(salt),
			Buffer.from(iv),
			Buffer.from(encrypted),
		]);

		return result.toString("base64");
	} catch (error: unknown) {
		if (error instanceof Error) {
			throw new Error(`Encryption failed: ${error.message}`);
		}
		throw new Error("Encryption failed");
	}
}

// A stored ciphertext keeps its salt, so decrypting the same value again (a storage integration's config
// on every Drive request) would repeat the same 100,000-iteration PBKDF2; the key only depends on the salt.
const DECRYPT_KEY_CACHE_SIZE = 256;
const decryptKeys = new Map<string, Promise<CryptoKey>>();

function decryptKey(salt: Uint8Array<ArrayBuffer>): Promise<CryptoKey> {
	const id = `${ENCRYPTION_KEY() ?? ""}:${Buffer.from(salt).toString("hex")}`;
	const cached = decryptKeys.get(id);
	if (cached) {
		decryptKeys.delete(id);
		decryptKeys.set(id, cached);
		return cached;
	}
	const key = deriveKey(salt);
	decryptKeys.set(id, key);
	key.catch(() => decryptKeys.delete(id));
	if (decryptKeys.size > DECRYPT_KEY_CACHE_SIZE) {
		const oldest = decryptKeys.keys().next().value;
		if (oldest !== undefined) decryptKeys.delete(oldest);
	}
	return key;
}

export async function decrypt(encryptedText: string): Promise<string> {
	if (!encryptedText) {
		throw new Error("Cannot decrypt empty or null text");
	}

	try {
		const encrypted = Buffer.from(encryptedText, "base64");

		const salt = encrypted.subarray(0, SALT_LENGTH);
		const iv = encrypted.subarray(SALT_LENGTH, SALT_LENGTH + IV_LENGTH);
		const content = encrypted.subarray(SALT_LENGTH + IV_LENGTH);

		const key = await decryptKey(salt);

		const decrypted = await crypto.subtle.decrypt(
			{
				name: ALGORITHM.name,
				iv,
			},
			key,
			content,
		);

		return new TextDecoder().decode(decrypted);
	} catch (error: unknown) {
		if (error instanceof Error) {
			throw new Error(`Decryption failed: ${error.message}`);
		}
		throw new Error("Decryption failed");
	}
}

const PASSWORD_KEY_LENGTH = 32;
const PASSWORD_ITERATIONS = 100000;
const PASSWORD_HASH = "SHA-256";
const PASSWORD_V2_PREFIX = "pbkdf2-sha256$";
const PASSWORD_V2_ITERATIONS = 600000;
const PASSWORD_MAX_ITERATIONS = 10_000_000;

async function derivePasswordBits(
	password: string,
	salt: Uint8Array<ArrayBuffer>,
	iterations: number,
) {
	const keyMaterial = await crypto.subtle.importKey(
		"raw",
		new TextEncoder().encode(password),
		"PBKDF2",
		false,
		["deriveBits"],
	);

	const derived = await crypto.subtle.deriveBits(
		{
			name: "PBKDF2",
			salt,
			iterations,
			hash: PASSWORD_HASH,
		},
		keyMaterial,
		PASSWORD_KEY_LENGTH * 8,
	);

	return Buffer.from(derived);
}

export async function hashPassword(password: string): Promise<string> {
	if (!password) {
		throw new Error("Cannot hash empty or null password");
	}

	const salt = crypto.getRandomValues(new Uint8Array(SALT_LENGTH));

	if (serverEnv().CAP_STRONGER_PASSWORD_HASHES) {
		const derived = await derivePasswordBits(
			password,
			salt,
			PASSWORD_V2_ITERATIONS,
		);
		return `${PASSWORD_V2_PREFIX}${PASSWORD_V2_ITERATIONS}$${Buffer.from(salt).toString("base64")}$${derived.toString("base64")}`;
	}

	const derived = await derivePasswordBits(password, salt, PASSWORD_ITERATIONS);
	const result = Buffer.concat([Buffer.from(salt), derived]);

	return result.toString("base64");
}

async function verifyPasswordV2(stored: string, password: string) {
	const [encodedIterations, encodedSalt, encodedHash, extra] = stored
		.slice(PASSWORD_V2_PREFIX.length)
		.split("$");
	const iterations = Number(encodedIterations);
	if (
		extra !== undefined ||
		!encodedSalt ||
		!encodedHash ||
		!Number.isSafeInteger(iterations) ||
		iterations < 1 ||
		iterations > PASSWORD_MAX_ITERATIONS
	) {
		return false;
	}
	const salt = new Uint8Array(Buffer.from(encodedSalt, "base64"));
	const hash = Buffer.from(encodedHash, "base64");
	if (salt.length !== SALT_LENGTH || hash.length !== PASSWORD_KEY_LENGTH) {
		return false;
	}
	const derived = await derivePasswordBits(password, salt, iterations);
	return timingSafeEqual(hash, derived);
}

export async function verifyPassword(
	stored: string,
	password: string,
): Promise<boolean> {
	if (!stored || !password) return false;
	if (stored.startsWith(PASSWORD_V2_PREFIX)) {
		return verifyPasswordV2(stored, password);
	}

	const data = Buffer.from(stored, "base64");
	const salt = new Uint8Array(data.subarray(0, SALT_LENGTH));
	const hash = data.subarray(SALT_LENGTH);

	const derived = await derivePasswordBits(password, salt, PASSWORD_ITERATIONS);

	return timingSafeEqual(Buffer.from(hash), derived);
}

export const bindVerificationToken = (identifier: string, token: string) =>
	createHash("sha256").update(`${identifier}:${token}`).digest("hex");
