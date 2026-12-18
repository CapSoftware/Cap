import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
	existsSync,
	mkdirSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import {
	bundleArguments,
	bundleEnvironment,
	captureHelperBundle,
	captureHelperFiles,
	captureHelperInfoPlist,
	captureHelperLibraryChanges,
	gpuiBinaryPath,
	gpuiDirectory,
	gpuiPlatformConfig,
	mainBinaryName,
	parseOptions,
	targetPlatform,
	verifyWindowsFfmpeg,
} from "./bundle-gpui.mjs";

const readJson = (relative) =>
	JSON.parse(readFileSync(new URL(relative, import.meta.url), "utf8"));

const gpuiConfig = readJson("../apps/desktop-gpui/tauri.conf.json");

// Every Cap install since 0.6.0 checks for updates at this endpoint and only
// accepts packages signed for this key, so neither can change.
const shippedUpdaterPubkey =
	"dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEUyOTAzOTdFNzJFQkRFOTMKUldTVDN1dHlmam1RNHFXb1VYTXlrQk1iMFFkcjN0YitqZlA5WnZNY0ZtQ1dvM1dxK211M3VIYUQK";

test("targets map to their packaging platform and main binary", () => {
	assert.equal(targetPlatform("aarch64-apple-darwin"), "darwin");
	assert.equal(targetPlatform("x86_64-pc-windows-msvc"), "win32");
	assert.equal(targetPlatform("x86_64-unknown-linux-gnu"), "linux");
	assert.equal(targetPlatform("wasm32-unknown-unknown"), null);
	assert.equal(mainBinaryName("x86_64-pc-windows-msvc"), "Cap.exe");
	assert.equal(mainBinaryName("aarch64-apple-darwin"), "Cap");
	assert.equal(
		gpuiBinaryPath("x86_64-pc-windows-msvc"),
		path.join(
			gpuiDirectory,
			"target/x86_64-pc-windows-msvc/release/cap-gpui.exe",
		),
	);
});

test("the GPUI app keeps the identity every existing install updates into", () => {
	assert.equal(gpuiConfig.productName, "Cap");
	assert.equal(gpuiConfig.mainBinaryName, "Cap");
	assert.equal(gpuiConfig.identifier, "so.cap.desktop");
	assert.equal(gpuiConfig.plugins.updater.pubkey, shippedUpdaterPubkey);
	assert.deepEqual(gpuiConfig.plugins.updater.endpoints, [
		"https://cdn.crabnebula.app/update/cap/cap/{{target}}/{{current_version}}",
	]);
	const installer = readFileSync(
		new URL("../apps/desktop-gpui/src/installer.rs", import.meta.url),
		"utf8",
	);
	assert.match(
		installer,
		new RegExp(
			`const UPDATER_PUBLIC_KEY: &str = "${gpuiConfig.plugins.updater.pubkey}";`,
		),
	);
	assert.deepEqual(gpuiConfig.plugins["deep-link"], {
		desktop: { schemes: ["cap-desktop"] },
	});
	assert.equal(gpuiConfig.bundle.createUpdaterArtifacts, true);
});

test("every committed file the GPUI bundle references exists", () => {
	const files = [
		...gpuiConfig.bundle.icon,
		gpuiConfig.bundle.macOS.entitlements,
		gpuiConfig.bundle.macOS.dmg.background,
		gpuiConfig.bundle.windows.nsis.headerImage,
		gpuiConfig.bundle.windows.nsis.sidebarImage,
		gpuiConfig.bundle.windows.nsis.installerIcon,
		gpuiConfig.bundle.windows.nsis.installerHooks,
		"Info.plist",
	];
	for (const file of files) {
		assert.ok(existsSync(path.join(gpuiDirectory, file)), file);
	}
	for (const source of Object.keys(gpuiConfig.bundle.resources)) {
		assert.ok(
			existsSync(path.join(gpuiDirectory, path.dirname(source))),
			source,
		);
	}
	for (const binary of gpuiConfig.bundle.externalBin) {
		assert.ok(
			existsSync(path.join(gpuiDirectory, path.dirname(binary))),
			binary,
		);
	}
});

test("the GPUI bundle ships one CLI sidecar instead of two identical copies", () => {
	const names = gpuiConfig.bundle.externalBin.map((binary) =>
		path.basename(binary),
	);
	assert.deepEqual(names, ["cap-muxer", "cap-cli"]);
	assert.equal(gpuiConfig.bundle.windows.webviewInstallMode.type, "skip");
	assert.ok(
		!Object.values(gpuiConfig.bundle.resources).some((destination) =>
			destination.includes("rive"),
		),
	);
});

test("the Windows installer compresses with a window large enough to span both binaries", () => {
	assert.equal(gpuiConfig.bundle.windows.nsis.compression, "lzma");
	const hooks = readFileSync(
		path.join(gpuiDirectory, gpuiConfig.bundle.windows.nsis.installerHooks),
		"utf8",
	);
	const directives = hooks
		.split(/\r?\n/)
		.filter((line) => line.trim() && !line.trim().startsWith(";"));
	assert.equal(directives[0], "SetCompressorDictSize 128");
	assert.ok(
		directives.indexOf("SetCompressorDictSize 128") <
			directives.findIndex((line) => line.startsWith("!macro")),
	);
});

test("the Windows installer ends idle MCP servers but never a CLI recording", () => {
	const hooks = readFileSync(
		path.join(gpuiDirectory, gpuiConfig.bundle.windows.nsis.installerHooks),
		"utf8",
	);
	const macro = (name) =>
		hooks.match(
			new RegExp(`!macro ${name}\\r?\\n([\\s\\S]*?)!macroend`),
		)?.[1] ?? "";
	for (const hook of ["NSIS_HOOK_PREINSTALL", "NSIS_HOOK_PREUNINSTALL"]) {
		assert.match(macro(hook), /!insertmacro EndCapMcpServers/, hook);
	}
	assert.match(
		macro("NSIS_HOOK_PREINSTALL"),
		/CheckIfAppIsRunning "cap-gpui\.exe"/,
	);
	assert.doesNotMatch(hooks, /CheckIfAppIsRunning "cap-cli\.exe"/);
	const end = macro("EndCapMcpServers");
	assert.match(end, /\$\$_\.ExecutablePath -eq \$\$cli/);
	assert.match(end, /-match '\\smcp\\s\+serve\(\\s\|\$\$\)'/);
	assert.match(end, /Join-Path \$\$env:CAP_INSTALL_DIR 'cap-cli\.exe'/);
	const lines = end
		.split(/\r?\n/)
		.map((line) => line.trim())
		.filter(Boolean);
	assert.equal(lines[0], "Push $0");
	assert.deepEqual(lines.slice(-2), ["Pop $0", "Pop $0"]);
	assert.equal(lines.filter((line) => line.startsWith("Push ")).length, 1);
});

test("platform resources point at the shared native dependencies", () => {
	assert.deepEqual(gpuiPlatformConfig("darwin"), {
		bundle: {
			resources: {
				"../../target/native-deps/onnxruntime/lib/libonnxruntime.dylib":
					"onnxruntime/lib/libonnxruntime.dylib",
				"../../packaging/licenses/macos/NOTICE.txt": "licenses/NOTICE.txt",
				"src/text_capture/PaddleOCR-NOTICE.txt":
					"licenses/paddleocr/NOTICE.txt",
				"../../packaging/licenses/onnxruntime/LICENSE.txt":
					"licenses/onnxruntime/LICENSE.txt",
				"../../packaging/licenses/whisper.cpp/LICENSE.txt":
					"licenses/whisper.cpp/LICENSE.txt",
			},
		},
	});
	const windows = gpuiPlatformConfig("win32").bundle.resources;
	assert.equal(windows["../../target/ffmpeg/bin/*.dll"], "./");
	assert.equal(windows["../../target/native-deps/onnxruntime/lib/*.dll"], "./");
	assert.equal(
		windows["../../target/native-deps/onnxruntime/lib/ThirdPartyNotices.txt"],
		"licenses/onnxruntime/ThirdPartyNotices.txt",
	);
	assert.equal(windows["../../target/native-deps/vcruntime/*.dll"], "./");
	assert.equal(
		windows["../../target/ffmpeg/LICENSE"],
		"licenses/ffmpeg/LICENSE.txt",
	);
	assert.equal(
		windows["../../packaging/licenses/windows/NOTICE.txt"],
		"licenses/NOTICE.txt",
	);
	assert.equal(
		windows["../../packaging/licenses/onnxruntime/LICENSE.txt"],
		"licenses/onnxruntime/LICENSE.txt",
	);
	assert.equal(gpuiPlatformConfig("linux"), null);
});

test("the Windows installer copies nothing while a CLI from this install runs", () => {
	const hooks = readFileSync(
		path.join(gpuiDirectory, gpuiConfig.bundle.windows.nsis.installerHooks),
		"utf8",
	);
	const macro = (name) =>
		hooks.match(
			new RegExp(`!macro ${name}(?: [A-Z_]+)?\\r?\\n([\\s\\S]*?)!macroend`),
		)?.[1] ?? "";
	for (const hook of ["NSIS_HOOK_PREINSTALL", "NSIS_HOOK_PREUNINSTALL"]) {
		const body = macro(hook);
		assert.match(body, /!insertmacro WaitForCapCommandLineTools "/, hook);
		assert.ok(
			body.indexOf("EndCapMcpServers") <
				body.indexOf("WaitForCapCommandLineTools"),
			hook,
		);
	}
	const wait = macro("WaitForCapCommandLineTools");
	assert.match(
		wait,
		/\$\$_\.Name -eq 'cap-cli\.exe' -or \$\$_\.Name -eq 'cap-muxer\.exe'/,
	);
	assert.match(wait, /GetDirectoryName\(\$\$_\.ExecutablePath\) -eq \$\$dir/);
	assert.match(wait, /exit 2 \} catch \{ exit 0 \}/);
	assert.match(wait, /\$\{If\} \$0 == 2/);
	const probe = wait.indexOf('FindProcessCurrentUser "cap-cli.exe"');
	assert.ok(probe >= 0 && probe < wait.indexOf("nsExec::ExecToStack"));
	assert.match(wait, /FindProcessCurrentUser "cap-muxer\.exe"/);
	assert.match(
		wait,
		/MB_RETRYCANCEL[^\n]*\/SD IDCANCEL IDRETRY \$\{CapToolsCheck\}/,
	);
	assert.match(wait, /Abort "\$\{ABORT_TEXT\}"/);
	const lines = wait
		.split(/\r?\n/)
		.map((line) => line.trim())
		.filter(Boolean);
	assert.deepEqual(lines.slice(1, 3), ["Push $0", "Push $1"]);
	assert.deepEqual(lines.slice(-3), [
		"Pop $1",
		"Pop $0",
		"!undef CapToolsCheck",
	]);
});

test("tauri bundle runs against the GPUI crate with its pinned toolchain", () => {
	assert.deepEqual(bundleArguments("x86_64-unknown-linux-gnu", ["--verbose"]), [
		"tauri",
		"bundle",
		"--target",
		"x86_64-unknown-linux-gnu",
		"--verbose",
	]);
	const environment = bundleEnvironment({ PATH: "/bin" });
	assert.equal(environment.PATH, "/bin");
	assert.equal(environment.TAURI_APP_PATH, gpuiDirectory);
	assert.match(environment.RUSTUP_TOOLCHAIN, /^\d+\.\d+\.\d+$/);
});

test("signing builds can stop before bundling and rebundle without rebuilding", () => {
	assert.deepEqual(parseOptions(["--no-bundle"]), {
		skipBuild: false,
		noBundle: true,
		bundleArgs: [],
	});
	assert.deepEqual(parseOptions(["--skip-build", "--bundles", "nsis"]), {
		skipBuild: true,
		noBundle: false,
		bundleArgs: ["--bundles", "nsis"],
	});
});

test("the licence texts the macOS and Windows bundles ship are committed", () => {
	for (const platform of ["darwin", "win32"]) {
		const sources = Object.keys(gpuiPlatformConfig(platform).bundle.resources);
		assert.ok(sources.some((source) => source.endsWith("/NOTICE.txt")));
		for (const source of sources.filter(
			(source) =>
				source.startsWith("../../packaging/") ||
				source.startsWith("src/text_capture/"),
		)) {
			assert.ok(existsSync(path.join(gpuiDirectory, source)), source);
		}
	}
});

test("Windows rejects stale FFmpeg DLLs and changed package files", async (t) => {
	const root = mkdtempSync(path.join(tmpdir(), "cap-ffmpeg-"));
	t.after(() => rmSync(root, { recursive: true, force: true }));
	const bin = path.join(root, "bin");
	mkdirSync(bin);
	const stale = path.join(bin, "obsolete.DLL");
	writeFileSync(stale, "old");
	await assert.rejects(verifyWindowsFfmpeg(root), /Unexpected FFmpeg DLL/);
	rmSync(stale);
	await assert.rejects(verifyWindowsFfmpeg(root), /ENOENT/);
	writeFileSync(path.join(bin, "avcodec-61.dll"), "wrong bytes");
	await assert.rejects(
		verifyWindowsFfmpeg(root),
		/SHA-256 mismatch.*avcodec-61/,
	);
});

test("FFmpeg notices link to the source archives for the builds used by setup", () => {
	const setup = readFileSync(new URL("./setup.js", import.meta.url), "utf8");
	const notice = (directory) =>
		readFileSync(
			new URL(`../packaging/${directory}/NOTICE.txt`, import.meta.url),
			"utf8",
		);
	const builds = [
		...setup.matchAll(
			/const NATIVE_DEPS_VERSION = "([^"]+)";[\s\S]*?const NATIVE_DEPS_ASSETS = \{([^}]+)\}/g,
		),
	];
	assert.equal(builds.length, 2);
	for (const [, version, assets] of builds) {
		const directories = assets.includes("-darwin-")
			? ["licenses/macos"]
			: ["linux/licenses/deb", "linux/licenses/rpm", "linux/licenses/appimage"];
		const names = [...assets.matchAll(/"(native-deps-[^"]+)\.tar\.xz"/g)];
		assert.equal(names.length, 2);
		for (const directory of directories) {
			const contents = notice(directory);
			for (const [, name] of names) {
				const url = `https://github.com/spacedriveapp/native-deps/releases/download/${version}/${name}-src.tar.xz`;
				assert.ok(contents.includes(url), `${directory} must include ${url}`);
			}
		}
	}
	const windows = notice("licenses/windows");
	const version = setup.match(/const FFMPEG_VERSION = "([^"]+)"/)?.[1];
	assert.ok(version);
	assert.ok(
		windows.includes(
			`https://github.com/GyanD/codexffmpeg/releases/tag/${version}`,
		),
	);
	assert.ok(
		windows.includes(
			"https://github.com/FFmpeg/FFmpeg/archive/b08d7969c550a804a59511c7b83f2dd8cc0499b8.tar.gz",
		),
	);
});

test(
	"release asset selection rejects missing, empty and duplicate packages and missing signatures",
	{ skip: process.platform === "win32" },
	(t) => {
		const workflow = readFileSync(
			new URL("../.github/workflows/desktop-release.yml", import.meta.url),
			"utf8",
		);
		const script = workflow
			.split("- name: Locate release assets")[1]
			.split("run: |")[1]
			.split("\n        env:")[0];
		const root = mkdtempSync(path.join(tmpdir(), "cap-release-"));
		t.after(() => rmSync(root, { recursive: true, force: true }));
		function locate(runner, version = "0.7.0") {
			writeFileSync(path.join(root, "outputs"), "");
			const result = spawnSync("bash", ["-c", script], {
				cwd: root,
				encoding: "utf8",
				env: {
					PATH: process.env.PATH,
					CAP_BUNDLE: "Cap bundle",
					GITHUB_OUTPUT: "outputs",
					RUNNER_OS: runner,
					VERSION: version,
				},
			});
			assert.ifError(result.error);
			return {
				status: result.status,
				outputs: readFileSync(path.join(root, "outputs"), "utf8").trim(),
			};
		}
		function put(file, contents = "fixture") {
			const name = path.join(root, "Cap bundle", file);
			mkdirSync(path.dirname(name), { recursive: true });
			writeFileSync(name, contents);
		}
		assert.equal(locate("Windows").status, 1);
		put("nsis/Cap.exe", "");
		put("nsis/Cap.exe.sig");
		assert.equal(locate("Windows").status, 1);
		put("nsis/Cap.exe");
		assert.deepEqual(locate("Windows"), {
			status: 0,
			outputs: "cap_installer=Cap bundle/nsis/Cap.exe",
		});
		put("nsis/other.exe");
		assert.equal(locate("Windows").status, 1);
		put("dmg/Cap.dmg");
		put("macos/Cap.app.tar.gz");
		assert.equal(locate("macOS").status, 1);
		put("macos/Cap.app.tar.gz.sig");
		assert.deepEqual(locate("macOS"), {
			status: 0,
			outputs:
				"cap_dmg=Cap bundle/dmg/Cap.dmg\ncap_update=Cap bundle/macos/Cap.app.tar.gz",
		});
		for (const file of [
			"deb/Cap.deb",
			"appimage/Cap.AppImage",
			"arch/Cap.pkg.tar.zst",
		]) {
			put(file);
			put(`${file}.sig`);
		}
		assert.equal(locate("Linux").status, 1);
		const nightly = locate("Linux", "0.7.0-nightly.1");
		assert.equal(nightly.status, 0);
		assert.doesNotMatch(nightly.outputs, /cap_rpm/);
		put("rpm/Cap.rpm");
		put("rpm/Cap.rpm.sig");
		assert.deepEqual(locate("Linux"), {
			status: 0,
			outputs: `${nightly.outputs}\ncap_rpm=Cap bundle/rpm/Cap.rpm`,
		});
	},
);

test("the capture helper bundle loads Cap.app's frameworks and has its own identity", () => {
	const otool = `/x/Cap.app/Contents/MacOS/Cap:
	@executable_path/../Frameworks/Spacedrive.framework/Libraries/libavcodec.61.19.100.dylib (compatibility version 61.0.0, current version 61.19.100)
	/System/Library/Frameworks/AVFoundation.framework/Versions/A/AVFoundation (compatibility version 1.0.0, current version 2.0.0)
`;
	assert.deepEqual(captureHelperLibraryChanges(otool), [
		[
			"@executable_path/../Frameworks/Spacedrive.framework/Libraries/libavcodec.61.19.100.dylib",
			"@executable_path/../../../../Frameworks/Spacedrive.framework/Libraries/libavcodec.61.19.100.dylib",
		],
	]);
	const plist = captureHelperInfoPlist("1.2.3");
	assert.match(plist, /<string>so\.cap\.desktop\.capture-helper<\/string>/);
	assert.match(
		plist,
		/<key>CFBundleExecutable<\/key>\n\t<string>cap-capture-helper<\/string>/,
	);
	assert.match(
		plist,
		/<key>CFBundleVersion<\/key>\n\t<string>1\.2\.3<\/string>/,
	);
	assert.doesNotMatch(gpuiConfig.identifier, /capture-helper/);
	const helper = path.join(
		gpuiDirectory,
		"target",
		"t",
		"release",
		"capture-helper",
		captureHelperBundle,
	);
	assert.deepEqual(captureHelperFiles(helper), {
		"Helpers/Cap Capture Helper.app": path.join(
			"target",
			"t",
			"release",
			"capture-helper",
			captureHelperBundle,
		),
	});
});

test("the capture helper's signing retries a timestamp failure and nothing else", async () => {
	const { signCaptureHelper, isCodesignTimestampFailure } = await import(
		"./bundle-gpui.mjs"
	);
	const timestamp =
		"/tmp/Cap Capture Helper.app: The timestamp service is not available.\n";
	assert.equal(isCodesignTimestampFailure(timestamp), true);
	assert.equal(
		isCodesignTimestampFailure(
			"/tmp/x.app: code object is not signed at all\n",
		),
		false,
	);

	const runs = [];
	const waits = [];
	const results = [
		{ status: 1, stderr: timestamp },
		{ status: 0, stderr: "" },
	];
	await signCaptureHelper(["--sign", "id", "helper.app"], {
		sign: (args) => {
			runs.push(args);
			return results.shift();
		},
		wait: async (ms) => waits.push(ms),
		log: () => {},
	});
	assert.equal(runs.length, 2);
	assert.deepEqual(waits, [15_000]);

	await assert.rejects(
		signCaptureHelper(["helper.app"], {
			sign: () => ({ status: 1, stderr: "helper.app: bad entitlements\n" }),
			wait: async () => assert.fail("must not wait"),
			log: () => {},
		}),
	);
	let tries = 0;
	await assert.rejects(
		signCaptureHelper(["helper.app"], {
			sign: () => {
				tries++;
				return { status: 1, stderr: timestamp };
			},
			wait: async () => {},
			log: () => {},
		}),
	);
	assert.equal(tries, 3);
});
