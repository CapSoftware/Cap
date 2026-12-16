#!/usr/bin/env node
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import { ConfigError, readConfig } from "./config";
import { defaultSamplePath, promptHidden, runQuickstart } from "./quickstart";
import { createInfraServer } from "./server";
import { SERVER_NAME } from "./version";

async function serve() {
	const server = createInfraServer(readConfig());
	process.stdin.on("close", () => process.exit(0));
	await server.connect(new StdioServerTransport());
}

async function quickstart(argv: string[]) {
	const stop = new AbortController();
	process.once("SIGINT", () => stop.abort());
	const code = await runQuickstart(argv, {
		env: process.env,
		out: (text) => process.stdout.write(text),
		err: (text) => process.stderr.write(text),
		askKey: process.stdin.isTTY
			? () => promptHidden(process.stdin, process.stderr)
			: null,
		signal: stop.signal,
		samplePath: defaultSamplePath(),
	});
	process.exit(code);
}

const [command, ...rest] = process.argv.slice(2);

(command === "quickstart" ? quickstart(rest) : serve()).catch(
	(error: unknown) => {
		const reason =
			error instanceof ConfigError
				? error.message
				: "The server could not start. Check that Node 20 or newer runs it.";
		process.stderr.write(`${SERVER_NAME}: ${reason}\n`);
		process.exit(1);
	},
);
