module.exports = (__app, _options) => {
	// Radix scales are CSS variables, which Tailwind cannot split into
	// channels, so an opacity modifier (bg-gray-12/15) used to compile to
	// nothing. A function colour lets the modifier mix the variable with
	// transparent instead. Plain utilities still get the bare variable:
	// Tailwind passes its own --tw-*-opacity variable for those.
	function withOpacity(variable) {
		return ({ opacityValue } = {}) =>
			opacityValue === undefined || String(opacityValue).startsWith("var(--tw-")
				? `var(${variable})`
				: `color-mix(in oklab, var(${variable}) calc(${opacityValue} * 100%), transparent)`;
	}

	function getColorScale(name, alpha = false) {
		const scale = {};
		for (let i = 1; i <= 12; i++) {
			scale[i] = withOpacity(`--${name}-${i}`);
			if (alpha) scale[`a${i}`] = `var(--${name}-a${i})`;
		}

		return scale;
	}

	const config = {
		// Cap's theme is a class on <body> set from the user's setting, not the
		// OS preference, so dark: variants follow that class.
		darkMode: "selector",
		content: [
			`../../apps/*/pages/**/*.{js,ts,jsx,tsx,mdx}`,
			`../../apps/*/components/**/*.{js,ts,jsx,tsx,mdx}`,
			`../../apps/*/app/**/*.{js,ts,jsx,tsx,mdx}`,
			`../../apps/*/src/**/*.{js,ts,jsx,tsx,mdx}`,
			"../../packages/*/src/**/*.{ts,tsx,html,stories.tsx}",
		],
		theme: {
			screens: {
				xs: "480px",
				sm: "640px",
				md: "768px",
				lg: "1024px",
				xl: "1280px",
				"2xl": "1536px",
			},
			fontWeight: {
				thin: "300",
				hairline: "300",
				extralight: "300",
				light: "300",
				normal: "400",
				medium: "500",
				semibold: "500",
				bold: "600",
				extrabold: "600",
				"extra-bold": "600",
			},
			extend: {
				typography: {
					DEFAULT: {
						css: {
							strong: {
								fontWeight: "500",
							},
							b: {
								fontWeight: "500",
							},
							h1: {
								fontWeight: "500",
							},
							h2: {
								fontWeight: "500",
							},
							h3: {
								fontWeight: "500",
							},
							h4: {
								fontWeight: "500",
							},
							h5: {
								fontWeight: "500",
							},
							h6: {
								fontWeight: "500",
							},
						},
					},
				},
				fontSize: {
					micro: ["11px", { lineHeight: "14px", letterSpacing: "0.02em" }],
					caption: ["12px", { lineHeight: "16px", letterSpacing: "0.01em" }],
					ui: ["13px", { lineHeight: "18px", letterSpacing: "0" }],
					body: ["14px", { lineHeight: "20px", letterSpacing: "0" }],
					"body-lg": [
						"16px",
						{ lineHeight: "24px", letterSpacing: "-0.005em" },
					],
					"title-sm": [
						"16px",
						{ lineHeight: "22px", letterSpacing: "-0.01em" },
					],
					title: ["20px", { lineHeight: "26px", letterSpacing: "-0.015em" }],
					"title-lg": [
						"24px",
						{ lineHeight: "30px", letterSpacing: "-0.02em" },
					],
					display: ["32px", { lineHeight: "36px", letterSpacing: "-0.025em" }],
				},
				// xs names that newer Tailwind ships by default; call sites use them.
				borderRadius: {
					xs: "0.125rem",
				},
				boxShadow: {
					xs: "var(--app-shadow-xs)",
					"app-xs": "var(--app-shadow-xs)",
					"app-sm": "var(--app-shadow-sm)",
					"app-md": "var(--app-shadow-md)",
					"app-pop": "var(--app-shadow-pop)",
					"app-ring": "var(--app-shadow-ring)",
					"app-inset": "inset 0 0 0 1px var(--app-line)",
				},
				transitionTimingFunction: {
					app: "var(--app-ease)",
					snap: "cubic-bezier(0.23, 1, 0.32, 1)",
					glide: "cubic-bezier(0.77, 0, 0.175, 1)",
					drawer: "cubic-bezier(0.32, 0.72, 0, 1)",
				},
				colors: {
					app: {
						bg: "var(--app-bg)",
						surface: "var(--app-surface)",
						raised: "var(--app-raised)",
						sunken: "var(--app-sunken)",
						hover: "var(--app-hover)",
						press: "var(--app-press)",
						line: "var(--app-line)",
						"line-strong": "var(--app-line-strong)",
						fg: "var(--app-fg)",
						"fg-muted": "var(--app-fg-muted)",
						"fg-subtle": "var(--app-fg-subtle)",
						accent: "var(--app-accent)",
						"accent-hover": "var(--app-accent-hover)",
						"accent-soft": "var(--app-accent-soft)",
						"accent-text": "var(--app-accent-text)",
						record: "var(--app-record)",
					},
					fg: {
						1: "var(--app-fg)",
						2: "var(--app-fg-muted)",
						3: "var(--app-fg-subtle)",
					},
					gray: getColorScale("gray", true),
					"gray-a": getColorScale("gray-a", true),
					blue: getColorScale("blue"),
					border: "hsl(var(--border))",
					input: "hsl(var(--input))",
					ring: "hsl(var(--ring))",
					background: "hsl(var(--background))",
					foreground: "hsl(var(--foreground))",
					primary: {
						DEFAULT: "var(--primary)",
						foreground: "hsl(var(--primary-foreground))",
					},
					"primary-2": "var(--primary-2)",
					"primary-3": "var(--primary-3)",
					secondary: {
						DEFAULT: "var(--secondary)",
						foreground: "var(--secondary-foreground)",
					},
					"secondary-2": "var(--secondary-2)",
					"secondary-3": "var(--secondary-3)",
					tertiary: "var(--tertiary)",
					"tertiary-2": "var(--tertiary-2)",
					"tertiary-3": "var(--tertiary-3)",
					filler: "var(--filler)",
					"filler-2": "var(--filler-2)",
					"filler-3": "var(--filler-3)",
					"filler-txt": "var(--filler-txt)",
					"hover-1": "var(--hover-1)",
					"hover-2": "var(--hover-2)",
					destructive: {
						DEFAULT: "hsl(var(--destructive))",
						foreground: "hsl(var(--destructive-foreground))",
					},
					muted: {
						DEFAULT: "hsl(var(--muted))",
						foreground: "hsl(var(--muted-foreground))",
					},
					accent: {
						DEFAULT: "hsl(var(--accent))",
						foreground: "hsl(var(--accent-foreground))",
					},
					popover: {
						DEFAULT: "hsl(var(--popover))",
						foreground: "hsl(var(--popover-foreground))",
					},
					card: {
						DEFAULT: "hsl(var(--card))",
						foreground: "hsl(var(--card-foreground))",
					},
					"black-transparent": {
						5: "rgba(18,22,31,0.05)",
						10: "rgba(18,22,31,0.1)",
						20: "rgba(18,22,31,0.2)",
						40: "rgba(18,22,31,0.4)",
						60: "rgba(18,22,31,0.6)",
						80: "rgba(18,22,31,0.8)",
					},
					"white-transparent": {
						5: "rgba(255,255,255,0.05)",
						10: "rgba(255,255,255,0.1)",
						20: "rgba(255,255,255,0.2)",
						40: "rgba(255,255,255,0.4)",
					},
					"blue-transparent": {
						10: "rgba(34,64,122,0.1)",
						20: "rgba(34,64,122,0.2)",
					},
					red: {
						50: "#FFEBEE",
						100: "#FFADBB",
						200: "#FF8599",
						300: "#FF4766",
						400: "#E03F5A",
					},
					"red-transparent": {
						20: "rgba(255,71,102,0.2)",
					},
				},
				backgroundImage: {
					"gradient-radial": "radial-gradient(var(--tw-gradient-stops))",
					"gradient-conic":
						"conic-gradient(from 180deg at 50% 50%, var(--tw-gradient-stops))",
				},
				fontFamily: {
					primary: ["var(--font-sf-pro-display)", "sans-serif"],
				},
				keyframes: {
					flyEmoji: {
						"0%": {
							transform: "translateY(0) scale(1)",
							opacity: "0.7",
						},
						"100%": {
							transform: "translateY(-150px) scale(2.5)",
							opacity: "0",
						},
					},
					// Prefixed on purpose. goober (the CSS-in-JS runtime behind
					// react-hot-toast) injects its own `@keyframes fadeIn` with a
					// 10px translateY in it, from a <style> tag appended to head
					// after our stylesheets — so the bare name resolved to its
					// version and every `animate-fadeIn` in the app quietly
					// travelled 10px. Worse, animating `transform` overrides an
					// element's inline transform for the duration, which is what
					// made centred dialogs render off-centre and then snap into
					// place when the animation ended. The class names below are
					// unchanged; only the keyframes they point at are now ours.
					capFadeIn: {
						from: { opacity: 0 },
						to: { opacity: 1 },
					},
					capFadeOut: {
						from: { opacity: 1 },
						to: { opacity: 0 },
					},
					bfDraw: {
						from: { strokeDashoffset: "1" },
						to: { strokeDashoffset: "0" },
					},
					bfFillIn: {
						from: { fillOpacity: "0" },
						to: { fillOpacity: "1" },
					},
					bfStrokeOut: {
						from: { strokeOpacity: "1" },
						to: { strokeOpacity: "0" },
					},
					bfGlowIn: {
						from: { opacity: "0" },
						to: { opacity: "1" },
					},
					bfRise: {
						from: { opacity: "0", transform: "translateY(14px)" },
						to: { opacity: "1", transform: "none" },
					},
					bfLine: {
						from: { transform: "scaleY(0)" },
						to: { transform: "scaleY(1)" },
					},
					bfPop: {
						"0%": { opacity: "0", transform: "scale(0.4)" },
						"60%": { opacity: "1", transform: "scale(1.25)" },
						"100%": { opacity: "1", transform: "scale(1)" },
					},
					bfRing: {
						from: { opacity: "0.9", transform: "scale(0.6)" },
						to: { opacity: "0", transform: "scale(2.6)" },
					},
					bfRiseFrame: {
						from: {
							opacity: "0.35",
							transform: "translateY(32px) scale(0.965)",
						},
						to: { opacity: "1", transform: "none" },
					},
				},
				animation: {
					flyEmoji: "flyEmoji 1.5s forwards",
					fadeIn: "capFadeIn 200ms ease-out",
					fadeOut: "capFadeOut 150ms ease-in",
					"bf-draw":
						"bfDraw 1.1s cubic-bezier(0.55,0,0.3,1) 0.05s both, bfStrokeOut 0.5s ease-out 0.95s both",
					"bf-fill": "bfFillIn 0.6s ease-out 0.45s both",
					"bf-glow-in": "bfGlowIn 0.9s ease-out 0.6s both",
					"bf-fade": "bfGlowIn 0.8s ease-out both",
					"bf-rise": "bfRise 0.8s cubic-bezier(0.16,1,0.3,1) both",
					"bf-rise-frame": "bfRiseFrame 1.1s cubic-bezier(0.16,1,0.3,1) both",
					"bf-line": "bfLine 1.2s cubic-bezier(0.65,0,0.35,1) both",
					"bf-pop": "bfPop 0.5s cubic-bezier(0.34,1.56,0.64,1) both",
					"bf-ring": "bfRing 1.4s cubic-bezier(0.16,1,0.3,1) both",
				},
			},
		},
		plugins: [
			require("tailwindcss-animate"),
			require("@tailwindcss/typography"),
			require("tailwind-scrollbar"),
			// Newer Tailwind names used across the shared primitives. Without
			// these they compile to nothing and rows fall back to the browser's
			// focus outline and lose their disabled styling.
			({ addUtilities, addVariant }) => {
				addUtilities({
					".outline-hidden": {
						outline: "2px solid transparent",
						"outline-offset": "2px",
					},
				});
				addVariant("data-disabled", "&[data-disabled]");
				addVariant("data-placeholder", "&[data-placeholder]");
			},
		],
	};
	return config;
};
