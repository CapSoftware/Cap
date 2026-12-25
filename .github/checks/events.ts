import { createJob, generateJobId, updateJob } from "./lib/job-manager";
import video from "./routes/video";

const start = globalThis.setInterval;
const stop = globalThis.clearInterval;
const timers = new Set<ReturnType<typeof setInterval>>();
let errors = 0;
globalThis.setInterval = new Proxy(start, {
	apply(fn, receiver, args) {
		const timer = Reflect.apply(fn, receiver, [
			() => {
				try {
					args[0]();
				} catch {
					errors++;
				}
			},
			...args.slice(1),
		]);
		timers.add(timer);
		return timer;
	},
});
globalThis.clearInterval = new Proxy(stop, {
	apply(fn, receiver, args) {
		timers.delete(args[0]);
		return Reflect.apply(fn, receiver, args);
	},
});
const server = Bun.serve({
	port: 0,
	hostname: "127.0.0.1",
	fetch: video.fetch,
});
for (const mode of ["finished", "disconnect", "cancel", "finish"]) {
	const job = createJob(generateJobId(), mode, "person");
	const finish = () =>
		updateJob(job.jobId, { phase: "complete", progress: 100 });
	if (mode === "finished") finish();
	const abort = new AbortController();
	const req = new Request(new URL(`/process/${job.jobId}/status`, server.url), {
		headers: { Accept: "text/event-stream" },
		signal: abort.signal,
	});
	const res = mode === "disconnect" ? await fetch(req) : await video.fetch(req);
	if (!res.ok || !res.body) throw Error(String(res.status));
	const reader = res.body.getReader();
	const read = async () => {
		const event = await reader.read();
		return event.done
			? "end"
			: JSON.parse(new TextDecoder().decode(event.value).replace(/^data: /, ""))
					.phase;
	};
	const first = await read();
	const during = timers.size;
	let last = "";
	if (mode === "disconnect") abort.abort();
	if (mode === "cancel") await reader.cancel();
	if (mode === "finish") {
		finish();
		last = await read();
	}
	if (mode === "finished" || mode === "finish") last += ` ${await read()}`;
	await Bun.sleep(2200);
	console.log(
		"RESULT",
		mode,
		first,
		last,
		"during",
		during,
		"after",
		timers.size,
		"errors",
		errors,
	);
	for (const timer of timers) clearInterval(timer);
	errors = 0;
}
server.stop(true);
process.exit(0);
