import { Hono } from "hono";
import { logger } from "hono/logger";
import { hasMediaServerSecret } from "./lib/auth";
import { beginRequest } from "./lib/lifecycle";
import { checkMediaRequestUrls } from "./lib/media-request-urls";
import audio from "./routes/audio";
import health from "./routes/health";
import liveTranscribe from "./routes/live-transcribe";
import video from "./routes/video";

const app = new Hono();

app.use("*", logger());
app.use("*", async (c, next) => {
	if (c.req.method === "GET" || c.req.method === "HEAD") return await next();
	const end = beginRequest();
	try {
		await next();
	} finally {
		end();
	}
});
app.use("/audio/*", checkMediaRequestUrls);
app.use("/video/*", checkMediaRequestUrls);

app.route("/health", health);
app.route("/audio", audio);
app.route("/video", video);
app.route("/live-transcribe", liveTranscribe);

app.get("/", (c) => {
	if (!hasMediaServerSecret(c)) return c.json({ status: "ok" });
	return c.json({
		name: "@cap/media-server",
		version: "1.0.0",
		endpoints: [
			"/health",
			"/audio/status",
			"/audio/check",
			"/audio/extract",
			"/audio/convert",
			"/video/status",
			"/video/probe",
			"/video/thumbnail",
			"/video/convert",
			"/video/process",
			"/video/prefetch",
			"/video/edit",
			"/video/process/:jobId/status",
			"/video/process/:jobId/cancel",
			"/video/cleanup",
			"/video/force-cleanup",
			"/live-transcribe/status",
			"/live-transcribe/sessions",
		],
	});
});

export default app;
