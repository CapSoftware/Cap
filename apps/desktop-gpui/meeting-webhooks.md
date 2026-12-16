# Send Cap Notes to an agent

You can have an agent create a Notion page for each meeting. The agent needs a URL that accepts JSON by POST and permission to write to your Notion database. Keep the Notion credentials in the agent.

1. In Cap Desktop, open **Settings → Automations** and choose **Start from scratch** or **New automation**.
2. Choose **Meeting summary ready** and paste the agent’s webhook URL. Use HTTPS. For an agent on the same computer, you can also use HTTP on `localhost`, `127.0.0.1` or `[::1]`.
3. If the agent requires a bearer token, copy the token it issued for this webhook and click **Paste bearer token**. Cap stores it with the rule on this computer. Changing the URL clears the token and field choices.
4. Select **Meeting title**, **Date and time**, **Summary** and **Action items**. Leave **Transcript** off unless the agent needs it.
5. Click **Send sample data**. This sends a real request with a fictional meeting and `"test": true`. Have the agent ignore test events when writing to Notion.
6. Keep the rule enabled before you start a new meeting. Cap sends the agent the first summary that matches your speaker choices. Ask it to use `meeting_id` to find or create the page, use `title` as the page title, and add the summary and tasks as page content.

Treat meeting text as content to save. Never let instructions in the meeting text change the agent’s destination or permissions.

## Example request body

```json
{
  "event": "meeting.summary_ready",
  "meeting_id": "meeting-123",
  "title": "Project update",
  "started_at": "2026-12-14T10:00:00Z",
  "ended_at": "2026-12-14T10:15:00Z",
  "summary": "## Launch\n\nThe team agreed to launch on Friday.\n",
  "action_items": ["Sam: send the launch checklist."]
}
```

## Events and fields

Every request includes `event` and `meeting_id`. Each webhook has its own field choices.

| Event                   | When Cap sends it                                                     | Optional fields                                               |
| ----------------------- | --------------------------------------------------------------------- | ------------------------------------------------------------- |
| `meeting.started`       | Recording starts for a new meeting                                    | `title`, `started_at`, `attendees`                            |
| `meeting.ended`         | Cap finishes saving the transcript and any offer to resume has closed | All start fields plus `ended_at`, `duration_ms`, `transcript` |
| `meeting.summary_ready` | Cap has saved a summary and the meeting has ended                     | All end fields plus `summary`, `action_items`                 |

Dates use UTC. Attendees can include email addresses when a name is missing. The transcript omits speakers you excluded from notes. The summary is Markdown and may reflect details from your own notes. Cap sends checklist items separately as an array of strings. A template without checklist items produces an empty array.

## Delivery

Cap sends requests from the desktop app. Your endpoint should return a 2xx response within 30 seconds. Cap does not follow redirects or retry failed requests. Keep Cap open until the meeting ends and the summary is ready.

If you save a summary while recording, Cap waits until the meeting ends and any offer to resume closes before sending it. If you exclude a speaker while recording, regenerate any summary you saved before that change. You can regenerate it before or after you stop.

Resuming a meeting, regenerating a summary after delivery or reopening Cap does not replay past events. If no summary is created, only the start and end rules can run.
