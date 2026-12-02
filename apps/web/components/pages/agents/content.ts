export const agentsSeo = {
	path: "/agents",
	url: "https://cap.so/agents",
	title: "Open source screen recorder for AI agents | Cap",
	description:
		"Cap is an open source screen recorder with instant share links. AI agents can record, share and manage recordings through the Cap CLI and MCP server.",
	keywords: [
		"screen recorder for AI agents",
		"AI agent screen recording",
		"MCP screen recorder",
		"screen recording MCP server",
		"Claude Code screen recorder",
		"Codex screen recording",
		"Cursor screen recorder",
		"OpenCode screen recording",
		"screen recording CLI",
		"record screen from the terminal",
		"command line screen recorder",
		"headless screen recording",
		"agent screen capture",
		"screen recorder API",
		"open source screen recorder for agents",
	],
} as const;

export const ANCHORS = {
	setup: "setup",
	harnesses: "harnesses",
	examples: "examples",
} as const;

export const POINTER_PROMPT =
	"Read https://cap.so/agents and set up Cap for me.";

export const INSTALLERS = {
	unix: "curl -fsSL https://cap.so/install-cli.sh | sh",
	windows: "irm https://cap.so/install-cli.ps1 | iex",
} as const;

export type HarnessKey = "claude" | "codex" | "cursor" | "opencode" | "mcp";

export type Harness = {
	key: HarnessKey;
	label: string;
	command?: string;
	config?: { file: string; lines: readonly string[] };
	changes: readonly { label: string; value: string }[];
	after: string;
};

const installCommand = (target: string) =>
	`cap agents install --target ${target} --component all --yes --json`;

export const harnesses: readonly Harness[] = [
	{
		key: "claude",
		label: "Claude Code",
		command: installCommand("claude"),
		changes: [
			{ label: "Skill", value: "~/.claude/skills/cap/SKILL.md" },
			{ label: "MCP server", value: "~/.claude.json" },
		],
		after:
			"Restart Claude Code to load it. Swap `--yes` for `--dry-run` to see every file it would touch first.",
	},
	{
		key: "codex",
		label: "Codex",
		command: installCommand("codex"),
		changes: [
			{ label: "Skill", value: "~/.codex/skills/cap/SKILL.md" },
			{ label: "MCP server", value: "~/.codex/config.toml" },
		],
		after:
			"Restart Codex to load it. `CODEX_HOME` is respected, and `--dry-run` previews every change first.",
	},
	{
		key: "cursor",
		label: "Cursor",
		command: installCommand("cursor"),
		changes: [
			{ label: "Skill", value: "~/.cursor/skills/cap/SKILL.md" },
			{ label: "MCP server", value: "~/.cursor/mcp.json" },
		],
		after:
			"Restart Cursor to load it. Swap `--yes` for `--dry-run` to see every file it would touch first.",
	},
	{
		key: "opencode",
		label: "OpenCode",
		config: {
			file: "opencode.json",
			lines: [
				"{",
				'  "$schema": "https://opencode.ai/config.json",',
				'  "mcp": {',
				'    "cap": {',
				'      "type": "local",',
				'      "command": ["cap", "mcp", "serve"],',
				'      "enabled": true',
				"    }",
				"  }",
				"}",
			],
		},
		changes: [{ label: "MCP server", value: "opencode.json" }],
		after:
			"Merge the entry without touching your other settings, restart OpenCode, then check it with `opencode mcp list`.",
	},
	{
		key: "mcp",
		label: "Any MCP client",
		config: {
			file: "your MCP config",
			lines: ['{ "command": "cap", "args": ["mcp", "serve"] }'],
		},
		changes: [{ label: "Transport", value: "Local stdio" }],
		after:
			"No MCP? Anything that can run a shell can use the CLI directly. `cap guide --json` lists every command.",
	},
];

export const VERIFY_LINES = [
	"cap auth status --json",
	"cap caps list --limit 1 --json",
] as const;

export const setupSteps = [
	{
		name: "Copy the prompt",
		text: "One prompt holds everything your agent needs to set Cap up.",
	},
	{
		name: "Paste it into your agent",
		text: "Claude Code, Codex, Cursor, OpenCode, or anything that can run a shell. It installs the CLI, connects itself and signs you in.",
	},
	{
		name: "Ask for anything",
		text: "Record a repro, summarize a Cap, tidy your library. It asks before anything records, uploads or costs money.",
	},
] as const;

export type ExampleKey =
	| "record"
	| "summarize"
	| "search"
	| "comment"
	| "analytics"
	| "import";

export type Example = {
	key: ExampleKey;
	title: string;
	prompt: string;
	command: string;
};

export const examples: readonly Example[] = [
	{
		key: "record",
		title: "Record a bug repro",
		prompt:
			"Record a 20 second repro of this bug, upload it and send me the link.",
		command: "cap record start --mode instant --duration 20 --json",
	},
	{
		key: "summarize",
		title: "Summarize a Cap",
		prompt:
			"Summarize this Cap with every decision, action item and timestamp: <Cap link>",
		command: "cap caps context <id> --json",
	},
	{
		key: "search",
		title: "Search your library",
		prompt:
			"Find my Caps about onboarding from last month and write me a short brief.",
		command: 'cap caps list --search "onboarding" --json',
	},
	{
		key: "comment",
		title: "Reply to comments",
		prompt:
			"Draft a reply to the latest comment on this Cap and post it once I approve.",
		command: 'cap caps comments reply <id> <comment-id> "<reply>" --yes --json',
	},
	{
		key: "analytics",
		title: "Check your analytics",
		prompt:
			"Show this month's views across my organization and explain what changed.",
		command: "cap analytics --organization <org> --range month --json",
	},
	{
		key: "import",
		title: "Move over from Loom",
		prompt:
			"Import this Loom video into the Product space and tell me when it is ready.",
		command:
			"cap caps import loom <url> --organization <org> --space Product --wait --yes --json",
	},
];

export const agentFaqs = [
	{
		question: "Can an AI agent record my screen with Cap?",
		answer:
			"Yes. The Cap CLI is a complete screen recorder for the terminal. It records displays and windows in Instant or Studio Mode from any shell, so Claude Code, Codex, Cursor, OpenCode, or any agent that can run commands can start and stop a recording, validate it, export it, and upload it for a share link. The agent checks capture readiness first and asks before recording starts.",
	},
	{
		question: "Which AI agents and coding tools work with Cap?",
		answer:
			"Claude Code, Codex, and Cursor get a one-command install that adds the Cap skill and a local MCP server. OpenCode and any other MCP client connect by adding the documented cap mcp serve entry. Anything that can run shell commands can use the CLI directly with no integration at all.",
	},
	{
		question: "Do I need to open the Cap app or the dashboard?",
		answer:
			"No. The installer puts cap on your PATH and brings Cap Desktop along with it, but you never have to open it. The only browser step is a one-time sign in. From then on your agent records, uploads, reads transcripts, posts comments, and manages folders, spaces, members, storage, billing, and analytics through the CLI and MCP. The app and the dashboard stay available whenever you want them.",
	},
	{
		question: "What is the Cap MCP server?",
		answer:
			"cap mcp serve exposes 82 Cap tools over local stdio: listing and reading Caps, transcripts, comments, reactions, sharing, folders, spaces, organizations, notifications, analytics, storage, billing, and developer resources, including developer video uploads and speech to text from a local file or a URL. Screen capture, Cap uploads, passwords, and credentials deliberately stay in the CLI, so no secret ever passes through the model.",
	},
	{
		question: "Is it safe to give an AI agent access to my recordings?",
		answer:
			"Cap's agent surface is built around explicit boundaries. Reads and waits never start paid work. Before any change the agent shows the exact Cap, the current state, the proposed change, and how it will verify the result, and only then passes --yes. Passwords, API keys, and storage credentials never enter the chat or MCP. Login uses the least-privileged creator profile by default, and permissions are enforced on the server, so installing the integration grants nothing by itself.",
	},
	{
		question: "Does Cap work in headless environments like CI or containers?",
		answer:
			"Yes, for everything except capture. Mint an API key from your Cap account settings, inject it as CAP_API_KEY, and the CLI and MCP server authenticate with that key's profile. Uploads, transcripts, comments, library management, and analytics all work headless. Recording a screen needs a machine with a display.",
	},
	{
		question: "Does my agent need to know Cap's commands in advance?",
		answer:
			"No. The installed binary is self-describing. cap guide --json returns the current command and schema contract, every command accepts --json, and recording and export stream newline-delimited JSON events. The Cap skill tells the agent to discover the contract this way instead of guessing flags, so it stays correct as Cap updates.",
	},
	{
		question: "Is Cap for Agents free?",
		answer:
			"The CLI and MCP server are part of Cap's open source codebase and free to use. Local recording, editing, and export are free on Mac, Windows, and Linux. Shareable links, transcripts, AI summaries, and team features follow your Cap plan, so the free plan is enough to try everything on this page and Cap Pro removes the limits.",
	},
	{
		question: "How do I point my agent at this page?",
		answer:
			"Paste a one-line prompt such as “Read https://cap.so/agents and set up Cap for me” into your agent. This page is written to be read by agents as well as people: it carries the full setup prompt, the per-agent install steps, and links to the operating instructions at cap.so/docs/agents, so an agent that fetches it has everything it needs.",
	},
] as const;

export const agentsSoftwareSchema = {
	"@context": "https://schema.org",
	"@type": "SoftwareApplication",
	"@id": "https://cap.so/agents#software",
	name: "Cap CLI and MCP server",
	alternateName: "Cap for Agents",
	url: agentsSeo.url,
	description:
		"A command line interface and local MCP server that let AI agents such as Claude Code, Codex, Cursor, and OpenCode record the screen, upload recordings, read transcripts and summaries, comment, and manage a Cap library without opening the app or dashboard.",
	applicationCategory: "MultimediaApplication",
	applicationSubCategory: "Screen recorder for AI agents",
	operatingSystem: ["macOS", "Windows", "Linux"],
	downloadUrl: "https://cap.so/download",
	installUrl: "https://cap.so/docs/agents/setup",
	softwareHelp: {
		"@type": "CreativeWork",
		url: "https://cap.so/docs/agents",
	},
	isAccessibleForFree: true,
	offers: {
		"@type": "Offer",
		price: 0,
		priceCurrency: "USD",
		url: "https://cap.so/download",
	},
	publisher: {
		"@type": "Organization",
		name: "Cap",
		url: "https://cap.so",
	},
	featureList: [
		"Screen and window recording from the command line",
		"Local MCP server with 82 tools for Claude Code, Codex, Cursor, OpenCode, and other MCP clients",
		"One-command install of the Cap skill and MCP configuration",
		"JSON output on every command and NDJSON events for recording and export",
		"Upload recordings and return share links",
		"Read transcripts, AI summaries, chapters, comments, and analytics",
		"Search and organize a video library with folders and spaces",
		"Confirmation before every mutation, upload, or paid action",
		"Least-privilege login profiles and API keys for headless use",
		"Open source and self-hostable",
	],
} as const;
