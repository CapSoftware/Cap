export function supportedLinuxBundles(version) {
	return version.includes("-")
		? ["deb", "appimage"]
		: ["deb", "rpm", "appimage"];
}

// Libraries are required by soname, which every rpm distribution provides
// under the same name (Fedora and openSUSE name the packages differently).
export const RPM_DEPENDS = [
	"libva.so.2()(64bit)",
	"libva-drm.so.2()(64bit)",
	"pulseaudio-utils",
	"libpipewire-0.3.so.0()(64bit)",
	"libasound.so.2()(64bit)",
	"libpulse.so.0()(64bit)",
	"libxkbcommon.so.0()(64bit)",
	"libxkbcommon-x11.so.0()(64bit)",
	"libX11.so.6()(64bit)",
	"libssl.so.3()(64bit)",
	"libcrypto.so.3()(64bit)",
	"libwayland-client.so.0()(64bit)",
	"libwayland-egl.so.1()(64bit)",
	"libEGL.so.1()(64bit)",
	"libvulkan.so.1()(64bit)",
];

// Capture Text reads with the system's Tesseract. Recommended, not required:
// Cap installs and runs without it, and says which package to add. RPM
// distributions name the package and its English data differently, so the
// binary is named instead (as the libraries above are by soname).
export const DEB_RECOMMENDS = ["tesseract-ocr", "tesseract-ocr-eng"];
export const RPM_RECOMMENDS = ["/usr/bin/tesseract"];

// Paths are relative to apps/desktop-gpui, where the config is written.
const root = "../..";

const licenses = "/usr/lib/cap/licenses";
const lgpl21 = `${root}/packaging/linux/licenses/pulseaudio/LGPL-2.1.txt`;

// `nativeDepsLicenses` names the licence files native-deps ships for its
// FFmpeg build and the codecs inside it (target/native-deps/licenses).
function licenseFiles(format, nativeDepsLicenses) {
	const files = {
		[`${licenses}/NOTICE.txt`]: `${root}/packaging/linux/licenses/${format}/NOTICE.txt`,
		[`${licenses}/onnxruntime/LICENSE.txt`]: `${root}/packaging/licenses/onnxruntime/LICENSE.txt`,
		[`${licenses}/whisper.cpp/LICENSE.txt`]: `${root}/packaging/licenses/whisper.cpp/LICENSE.txt`,
		[`${licenses}/freetype/FTL.TXT`]: `${root}/packaging/linux/licenses/freetype/FTL.TXT`,
		[`${licenses}/cldr/LICENSE.txt`]: `${root}/packaging/linux/licenses/cldr/LICENSE.txt`,
	};
	for (const name of [...new Set(nativeDepsLicenses)].toSorted()) {
		files[`${licenses}/native-deps/${name}`] =
			`${root}/target/native-deps/licenses/${name}`;
	}
	if (format !== "deb") {
		files[`${licenses}/alsa-plugins/LGPL-2.1.txt`] = lgpl21;
	}
	return files;
}

export function createLinuxBundleConfig(
	libraryNames,
	debDependencies = [],
	nativeDepsLicenses = [],
) {
	const files = {};
	for (const name of [...new Set(libraryNames)].toSorted()) {
		files[`/usr/lib/cap/${name}`] =
			`${root}/target/native-deps/cap-deb-libs/${name}`;
	}

	return {
		bundle: {
			linux: {
				deb: {
					depends: [...new Set([...debDependencies, "libasound2-plugins"])],
					recommends: [...DEB_RECOMMENDS],
					files: {
						...files,
						...licenseFiles("deb", nativeDepsLicenses),
						"/usr/lib/cap/package-format": `${root}/packaging/linux/deb`,
					},
				},
				rpm: {
					compression: { type: "zstd", level: 9 },
					depends: [...RPM_DEPENDS],
					recommends: [...RPM_RECOMMENDS],
					files: {
						...files,
						...licenseFiles("rpm", nativeDepsLicenses),
						// Loaded only when the host has no ALSA pulse plugin of its own:
						// openSUSE's pipewire-alsa conflicts with alsa-plugins-pulse.
						"/usr/lib/cap/alsa-lib/libasound_module_pcm_pulse.so": `${root}/target/native-deps/cap-appimage-libs/libasound_module_pcm_pulse.so`,
						"/usr/lib/cap/alsa-pulse.conf": `${root}/packaging/linux/alsa-pulse-rpm.conf`,
						"/usr/lib/cap/package-format": `${root}/packaging/linux/rpm`,
					},
				},
				appimage: {
					bundleMediaFramework: false,
					files: {
						...files,
						"/usr/bin/pactl": "/usr/bin/pactl",
						"/usr/bin/parec": "/usr/bin/parec",
						...licenseFiles("appimage", nativeDepsLicenses),
						[`${licenses}/pulseaudio/LGPL-2.1.txt`]: lgpl21,
						[`${licenses}/pulseaudio/NOTICE.txt`]: `${root}/packaging/linux/licenses/pulseaudio/NOTICE.txt`,
						"/usr/lib/alsa-lib/libasound_module_pcm_pulse.so": `${root}/target/native-deps/cap-appimage-libs/libasound_module_pcm_pulse.so`,
						"/usr/lib/cap/alsa-pulse.conf": `${root}/packaging/linux/alsa-pulse.conf`,
						// Set alone as ALSA_CONFIG_PATH: openSUSE's alsa-lib ignores a list of files.
						"/usr/lib/cap/alsa-pulse-appimage.conf": `${root}/packaging/linux/alsa-pulse-appimage.conf`,
						"/usr/lib/cap/package-format": `${root}/packaging/linux/appimage`,
					},
				},
			},
		},
	};
}
