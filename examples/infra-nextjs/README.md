# Cap Infra starter for Next.js

Upload a video from the browser, show its progress while it processes, and play it in the Cap player with captions. A webhook starts the captions as soon as the video is ready.

[![Deploy with Vercel](https://vercel.com/button)](https://vercel.com/new/clone?repository-url=https%3A%2F%2Fgithub.com%2FCapSoftware%2FCap%2Ftree%2Fmain%2Fexamples%2Finfra-nextjs&project-name=cap-infra-nextjs&repository-name=cap-infra-nextjs&env=CAP_SECRET_KEY&envDescription=Your%20Cap%20Infra%20secret%20key%20(csk_)&envLink=https%3A%2F%2Fcap.so%2Fdashboard%2Finfra)

## Run it

```bash
npx create-next-app@latest my-video-app --example https://github.com/CapSoftware/Cap/tree/main/examples/infra-nextjs
cd my-video-app
cp .env.example .env.local
```

Put your secret key in `.env.local` as `CAP_SECRET_KEY`. Get one at [cap.so/dashboard/infra](https://cap.so/dashboard/infra): a test key to try it free, a live key for production. Then:

```bash
npm run dev
```

Open [localhost:3000](http://localhost:3000) and pick a video.

## How it works

| File | What it does |
|------|--------------|
| `app/api/uploads/route.ts` | Creates the upload with your secret key and gives the browser a token for that one video |
| `lib/upload.ts` | Sends the file from the browser to Cap in parts with that token, and renews it if it expires |
| `app/api/videos/[id]/route.ts` | Reads the video's status, player link and captions |
| `app/api/videos/[id]/captions/route.ts` | Starts captions for a ready video and reports their progress |
| `app/api/webhooks/cap/route.ts` | Checks the signature of Cap's `video.ready` event and starts captions |
| `app/uploader.tsx` | The page: pick a file, upload, wait, play |

The secret key stays on the server. The browser only ever sees a short-lived upload token for its own video.

Captions are started by the webhook when one is set up, and by the page once the video is ready. Both send the same `Idempotency-Key`, so a video gets one transcript. A video with no speech gets none.

## Webhook

Local development works without one. On a deployed site:

1. In the [console](https://cap.so/dashboard/infra), open your app's Webhooks page and add `https://your-site.com/api/webhooks/cap`.
2. Copy its signing secret (`cws_`) into `CAP_WEBHOOK_SECRET`.
3. Send a test event from the console. The route answers `200`.

## Before you ship

The upload routes accept anyone who can reach them. Check your own session in `app/api/uploads/route.ts` and the other routes, and pass your user's id as `userId` when you create an upload so each user only sees their own videos. See [Scope videos to your users](https://cap.so/docs/api/get-started#7-scope-videos-to-your-users).

## Links

- [Agent quickstart](https://cap.so/docs/api/agent-quickstart)
- [Get started](https://cap.so/docs/api/get-started)
- [REST API](https://cap.so/docs/api/rest-api) and [OpenAPI](https://cap.so/openapi.json)
- [Webhooks](https://cap.so/docs/api/webhooks)
- [Player options](https://cap.so/docs/api/rest-api#share-and-embed)
