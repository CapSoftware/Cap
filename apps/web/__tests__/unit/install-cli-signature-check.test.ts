import { execFileSync } from "node:child_process";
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
