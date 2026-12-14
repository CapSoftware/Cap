import { execFile } from "node:child_process";
import fs from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { promisify } from "node:util";

const execute = promisify(execFile);
const load = createRequire(import.meta.url);

function wranglerCli(cfg) {
	if (cfg.cloudflareWrangler === false || cfg.cloudflareWrangler === "false")
		return null;
	for (const dir of (process.env.PATH ?? "").split(path.delimiter)) {
		if (!path.isAbsolute(dir)) continue;
		const cli = path.join(dir, "wrangler");
		if (fs.existsSync(cli)) return fs.realpathSync(cli);
	}
	return null;
}

export async function signedInWrangler(cfg, account, signal) {
	const cli = wranglerCli(cfg);
	if (!cli) return null;
	const cwd = fs.mkdtempSync(path.join(os.tmpdir(), "uxw-whoami-"));
	try {
		const { stdout } = await execute(cli, ["whoami", "--json"], {
			cwd,
			signal,
			timeout: 15000,
		});
		const user = JSON.parse(stdout);
		const root = path.resolve(path.dirname(cli), "..");
		if (
			user.loggedIn &&
			user.accounts?.some((item) => item.id === account) &&
			load(path.join(root, "package.json")).name === "wrangler"
		)
			return root;
	} catch {
		signal?.throwIfAborted();
	} finally {
		fs.rmSync(cwd, { recursive: true, force: true });
	}
	return null;
}

export async function whisperProxy(root, account, dir) {
	const { getPlatformProxy } = load(root);
	const configPath = path.join(dir, "wrangler.jsonc");
	fs.writeFileSync(
		configPath,
		JSON.stringify({
			name: "worm-transcription",
			account_id: account,
			compatibility_date: "2026-01-01",
			ai: { binding: "AI", remote: true },
		}),
	);
	return getPlatformProxy({
		configPath,
		remoteBindings: true,
		persist: false,
		envFiles: [],
	});
}
