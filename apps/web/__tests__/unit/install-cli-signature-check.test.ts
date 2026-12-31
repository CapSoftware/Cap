import { execFileSync, spawnSync } from "node:child_process";
import {
	chmodSync,
	existsSync,
	mkdirSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";

import { GET as getPs1 } from "../../app/install-cli.ps1/route";
import { GET as getSh } from "../../app/install-cli.sh/route";

const FLAG = "CAP_INSTALL_CLI_VERIFY_SIGNATURE";

const original = process.env[FLAG];

const serve = async (get: () => Promise<Response>, flag?: string) => {
	if (flag === undefined) delete process.env[FLAG];
	else process.env[FLAG] = flag;
	const response = await get();
	return { body: await response.text(), headers: response.headers };
};

afterEach(() => {
	if (original === undefined) delete process.env[FLAG];
	else process.env[FLAG] = original;
});

describe("install-cli.sh signature check flag", () => {
	it("serves the same script for every value except 1", async () => {
		const off = await serve(getSh);
		for (const value of ["", "0", "true"]) {
			expect((await serve(getSh, value)).body).toBe(off.body);
		}
		expect(off.body).not.toContain("codesign");
		expect(off.body).not.toContain("spctl");
	});

	it("verifies the mounted app before anything is copied", async () => {
		const on = await serve(getSh, "1");
		const verify = on.body.indexOf('verify_cap_desktop_macos "$SOURCE_APP"');
		const copy = on.body.indexOf('ditto "$SOURCE_APP" "$APP_TMP"');

		expect(on.body).toContain('codesign --verify --deep --strict "$1"');
		expect(on.body).toContain('CAP_DESKTOP_TEAM_ID="47B7FCLL43"');
		expect(on.body).toContain('spctl --assess --type execute "$1"');
		expect(verify).toBeGreaterThan(0);
		expect(verify).toBeLessThan(copy);
	});

	it("keeps the rest of the script and the headers unchanged", async () => {
		const off = await serve(getSh);
		const on = await serve(getSh, "1");
		const withoutCheck = on.body
			.replace(/\n\nCAP_DESKTOP_TEAM_ID=[\s\S]*?\n}(?=\n)/, "")
			.replace('\n\n\tverify_cap_desktop_macos "$SOURCE_APP"', "");

		expect(withoutCheck).toBe(off.body);
		expect(Object.fromEntries(on.headers)).toEqual(
			Object.fromEntries(off.headers),
		);
	});

	it("parses as POSIX sh in both modes", async () => {
		for (const flag of [undefined, "1"]) {
			const { body } = await serve(getSh, flag);
			expect(() =>
				execFileSync("sh", ["-n"], { input: body, stdio: "pipe" }),
			).not.toThrow();
		}
	});
});

const STUBS: Record<string, string> = {
	uname: `case "$1" in -s) echo Darwin ;; -m) echo arm64 ;; *) echo Darwin ;; esac`,
	curl: `while [ "$#" -gt 0 ]; do if [ "$1" = "-o" ]; then : > "$2"; fi; shift; done`,
	hdiutil: `if [ "$1" = "attach" ]; then
	while [ "$#" -gt 0 ]; do if [ "$1" = "-mountpoint" ]; then MOUNT="$2"; fi; shift; done
	mkdir -p "$MOUNT/Cap.app/Contents/MacOS"
	printf '#!/bin/sh\\nexit 0\\n' > "$MOUNT/Cap.app/Contents/MacOS/cap-cli"
	chmod +x "$MOUNT/Cap.app/Contents/MacOS/cap-cli"
fi`,
	ditto: `echo "ditto $*" >> "$STUB_LOG"; cp -R "$1" "$2"`,
	codesign: `echo "codesign $*" >> "$STUB_LOG"
case "$1" in
	--verify) exit "$FAKE_CODESIGN_VERIFY" ;;
	-dv) echo "TeamIdentifier=$FAKE_TEAM_ID" >&2 ;;
esac`,
	spctl: `echo "spctl $*" >> "$STUB_LOG"; exit "$FAKE_SPCTL"`,
};

const runMacInstall = (
	script: string,
	fake: { verify: number; teamId: string; spctl: number },
) => {
	const root = mkdtempSync(join(tmpdir(), "cap-install-cli-"));
	try {
		const bin = join(root, "bin");
		const apps = join(root, "Applications");
		const home = join(root, "home");
		const log = join(root, "stub.log");
		for (const dir of [bin, apps, home]) mkdirSync(dir, { recursive: true });
		writeFileSync(log, "");
		for (const [name, body] of Object.entries(STUBS)) {
			writeFileSync(join(bin, name), `#!/bin/sh\n${body}\n`);
			chmodSync(join(bin, name), 0o755);
		}
		const result = spawnSync("sh", ["-s"], {
			input: script,
			encoding: "utf8",
			env: {
				NODE_ENV: "test",
				PATH: `${bin}:/usr/bin:/bin`,
				HOME: home,
				TMPDIR: root,
				CAP_DESKTOP_INSTALL_DIR: apps,
				CAP_DESKTOP_FORCE_INSTALL: "1",
				CAP_CLI_INSTALL_DIR: join(home, "bin"),
				CAP_NO_MODIFY_PATH: "1",
				STUB_LOG: log,
				FAKE_CODESIGN_VERIFY: String(fake.verify),
				FAKE_TEAM_ID: fake.teamId,
				FAKE_SPCTL: String(fake.spctl),
			},
		});
		return {
			status: result.status,
			stderr: result.stderr,
			calls: readFileSync(log, "utf8"),
			installed: existsSync(join(apps, "Cap.app/Contents/MacOS/cap-cli")),
		};
	} finally {
		rmSync(root, { recursive: true, force: true });
	}
};

describe("install-cli.sh signature check on macOS", () => {
	const good = { verify: 0, teamId: "47B7FCLL43", spctl: 0 };

	it("installs an app that passes every check", async () => {
		const { body } = await serve(getSh, "1");
		const run = runMacInstall(body, good);

		expect(run.status).toBe(0);
		expect(run.installed).toBe(true);
		expect(run.calls).toContain("codesign --verify --deep --strict");
		expect(run.calls).toContain("spctl --assess --type execute");
		expect(run.calls).toContain("ditto ");
	});

	it.each([
		["a broken signature", { ...good, verify: 1 }, "code signature check"],
		["another team", { ...good, teamId: "ABCDE12345" }, "not signed by Cap"],
		["an unsigned app", { ...good, teamId: "not set" }, "not signed by Cap"],
		["a Gatekeeper rejection", { ...good, spctl: 3 }, "rejected by Gatekeeper"],
	])("refuses %s and installs nothing", async (_, fake, message) => {
		const { body } = await serve(getSh, "1");
		const run = runMacInstall(body, fake);

		expect(run.status).not.toBe(0);
		expect(run.stderr).toContain(message);
		expect(run.stderr).toContain("Nothing was installed.");
		expect(run.calls).not.toContain("ditto ");
		expect(run.installed).toBe(false);
	});

	it("does not check anything when the flag is off", async () => {
		const { body } = await serve(getSh);
		const run = runMacInstall(body, { ...good, verify: 1 });

		expect(run.status).toBe(0);
		expect(run.installed).toBe(true);
		expect(run.calls).not.toContain("codesign");
		expect(run.calls).not.toContain("spctl");
	});
});

describe("install-cli.ps1 signature check flag", () => {
	it("serves the same script for every value except 1", async () => {
		const off = await serve(getPs1);
		for (const value of ["", "0", "true"]) {
			expect((await serve(getPs1, value)).body).toBe(off.body);
		}
		expect(off.body).not.toContain("Get-AuthenticodeSignature");
	});

	it("checks the installer before it runs", async () => {
		const on = await serve(getPs1, "1");
		const check = on.body.indexOf(
			"\t\tAssert-CapInstallerSignature $installerPath",
		);
		const run = on.body.indexOf("Start-Process -FilePath $installerPath");

		expect(on.body).toContain(
			"$signature = Get-AuthenticodeSignature -FilePath $path",
		);
		const importModule = on.body.indexOf(
			'Import-Module (Join-Path $PSHOME "Modules\\Microsoft.PowerShell.Security")',
		);
		expect(importModule).toBeGreaterThan(0);
		expect(importModule).toBeLessThan(
			on.body.indexOf("Get-AuthenticodeSignature -FilePath"),
		);
		expect(on.body).toContain('$signature.Status -ne "Valid"');
		expect(on.body).toContain("CN=SignPath Foundation");
		expect(on.body).toContain('$productName -ne "Cap"');
		expect(check).toBeGreaterThan(0);
		expect(check).toBeLessThan(run);
	});

	it("keeps the rest of the script and the headers unchanged", async () => {
		const off = await serve(getPs1);
		const on = await serve(getPs1, "1");
		const withoutCheck = on.body
			.replace(/\n\nfunction Assert-CapInstallerSignature[\s\S]*?\n}(?=\n)/, "")
			.replace("\n\t\tAssert-CapInstallerSignature $installerPath", "");

		expect(withoutCheck).toBe(off.body);
		expect(Object.fromEntries(on.headers)).toEqual(
			Object.fromEntries(off.headers),
		);
	});
});
