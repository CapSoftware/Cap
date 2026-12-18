const config = require("@cap/ui/tailwind")("web");

const scale = (name) => {
	const steps = {};
	for (let i = 1; i <= 12; i++) steps[i] = `var(--${name}-${i})`;
	return steps;
};

const colors = config.theme.extend.colors;

Object.assign(colors.app, {
	"surface-hover": "var(--app-surface-hover)",
	"accent-fill": "var(--app-accent-fill)",
	"accent-fill-hover": "var(--app-accent-fill-hover)",
	danger: "var(--app-danger)",
	"danger-hover": "var(--app-danger-hover)",
	"danger-soft": "var(--app-danger-soft)",
	"danger-line": "var(--app-danger-line)",
	"danger-text": "var(--app-danger-text)",
});

// Radix status scales (imported in app/globals.css with their dark files).
// Red keeps its legacy 50-400 keys next to the numbered steps.
colors.red = { ...scale("red"), ...colors.red };
colors.green = scale("green");
colors.amber = scale("amber");
colors.purple = scale("purple");

module.exports = config;
