# Cap Infra with Next.js

A Next.js App Router site that uploads videos to [Cap Infra](https://cap.so/infra), shows upload progress, receives the `video.ready` webhook and plays the result. Copy it into your project or deploy it as it is.

[![Deploy with Vercel](https://vercel.com/button)](https://vercel.com/new/clone?repository-url=https%3A%2F%2Fgithub.com%2FCapSoftware%2FCap%2Ftree%2Fmain%2Fexamples%2Finfra-nextjs&project-name=cap-infra-nextjs&repository-name=cap-infra-nextjs&env=CAP_SECRET_KEY&envDescription=The%20secret%20key%20of%20your%20Cap%20Infra%20app.%20Use%20the%20free%20test%20key%20(csk_test_)%20to%20try%20it.&envLink=https%3A%2F%2Fcap.so%2Fdocs%2Fapi%2Fnextjs)

## What it does

1. The browser asks your server for an upload. The server creates it with the secret key and returns an upload token that can upload that one video and nothing else. The secret key never reaches the browser.
2. The browser sends the file straight to Cap in 8 MB parts, six at a time, with a progress bar. When the token expires mid-upload it gets a new one from your server and carries on.
3. Cap processes the video. The video page checks its status every few seconds and shows the player once it is ready.
4. Cap also posts a signed `video.ready` event to your server. The webhook route checks the signature and hands the event to `lib/video-events.ts`.
5. The player plays the adaptive HLS stream with hls.js, falls back to the MP4, and shows a share link and embed code for Cap's hosted player.

## Run it locally

You need Node 20.9 or later and a Cap Infra app. Create one at [cap.so/dashboard/infra](https://cap.so/dashboard/infra) and copy its test key from the API keys page. Test keys start with `csk_test_`, cost nothing and need no credit.

```bash
npx create-next-app@latest --example https://github.com/CapSoftware/Cap/tree/main/examples/infra-nextjs my-video-site
cd my-video-site
cp .env.example .env.local
```

Put the key in `.env.local` as `CAP_SECRET_KEY`, then:

```bash
npm run dev
```

Open [localhost:3000](http://localhost:3000) and choose a video.

## Receive webhooks

Cap only sends webhooks to a public https URL. Deploy the site first, or expose your local server with a tunnel such as `cloudflared tunnel --url http://localhost:3000`. Then register the endpoint:

```bash
CAP_SECRET_KEY=csk_... npm run create-webhook -- https://your-site.example.com
```

It registers `https://your-site.example.com/api/webhooks/cap` and prints the signing secret once. Put it in `CAP_WEBHOOK_SECRET` and restart or redeploy. You can also add the endpoint on the app's Webhooks page in the console.

## Environment variables

| Name | Required | What it is |
|------|----------|------------|
| `CAP_SECRET_KEY` | Yes | The app's secret key (`csk_` or `csk_test_`). Server only. |
| `CAP_WEBHOOK_SECRET` | For webhooks | The endpoint's signing secret (`cws_`). Server only. |

Never prefix either with `NEXT_PUBLIC_`. That would send it to every visitor.

## Deploy with Vercel

Click the button above, paste your secret key and deploy. Then register the webhook with your new URL as shown above, add `CAP_WEBHOOK_SECRET` under Settings, Environment Variables, and redeploy.

## Make it yours

| File | What to change |
|------|----------------|
| `lib/user.ts` | Return the signed-in user's ID from your auth, and `null` when nobody is signed in. Every route passes it to Cap as `userId`, so a user only sees their own videos. |
| `lib/video-events.ts` | Save the ready video's `hlsUrl`, `mp4Url` and `posterUrl` in your database instead of logging them. An event can arrive more than once, so make the write idempotent, for example an upsert on the video ID. |
| `lib/limits.ts` | The largest file a visitor can upload. Cap refuses anything bigger. |

Until `lib/user.ts` checks a real session, anyone who can open the site can upload with your key. Use the test key while you try it.

## Files

| Path | Runs on | Does |
|------|---------|------|
| `app/api/uploads/route.ts` | Server | Creates an upload and returns its token |
| `app/api/uploads/[videoId]/token/route.ts` | Server | Renews the token of an upload that is still open |
| `app/api/videos/[videoId]/route.ts` | Server | Returns a video's status to the page |
| `app/api/webhooks/cap/route.ts` | Server | Verifies and handles Cap's webhooks |
| `lib/cap.ts` | Server | Calls the Cap Infra API with the secret key |
| `lib/webhook.ts` | Server | Checks the `Cap-Signature` header |
| `lib/upload.ts` | Browser | The multipart upload with progress and token renewal |
| `components/player.tsx` | Browser | HLS player with MP4 fallback |

The [Next.js guide](https://cap.so/docs/api/nextjs) walks through the same code, and the [REST API reference](https://cap.so/docs/api/rest-api) has every field and error.
