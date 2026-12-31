const CAP_ORIGIN = process.env.CAP_API_ORIGIN ?? "https://cap.so";
const secretKey = process.env.CAP_SECRET_KEY;
const site = process.argv[2];

if (!secretKey || !site) {
	console.error(
		"Usage: CAP_SECRET_KEY=csk_... npm run create-webhook -- https://your-site.example.com",
	);
	process.exit(1);
}

const url = new URL("/api/webhooks/cap", site).toString();
const response = await fetch(`${CAP_ORIGIN}/api/developer/v1/webhooks`, {
	method: "POST",
	headers: {
		Authorization: `Bearer ${secretKey}`,
		"Content-Type": "application/json",
	},
	body: JSON.stringify({ url, events: ["video.ready", "video.errored"] }),
});
const json = await response.json();

if (!response.ok) {
	console.error(
		`Cap answered ${response.status}: ${json.message ?? json.code}`,
	);
	process.exit(1);
}

console.log(
	`Webhook ${json.data.id} sends video.ready and video.errored to ${url}`,
);
console.log("Set this as CAP_WEBHOOK_SECRET. It is shown only once:");
console.log(json.data.secret);
