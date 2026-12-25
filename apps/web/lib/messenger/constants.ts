import type { MessengerAgent } from "@cap/database/schema";

export const MESSENGER_ADMIN_EMAIL = "richie@cap.so";
export const MESSENGER_ANON_COOKIE = "cap-messenger-anon-id";
export const MESSENGER_DEFAULT_KNOWLEDGE_TAG = "cap-support-knowledge";
export const MESSENGER_RATE_LIMITED_MESSAGE =
	"You're sending messages too quickly. Please wait a minute and try again.";
export const MESSENGER_SEND_UNCONFIRMED_MESSAGE =
	"We couldn't confirm that your message was sent. Check the chat before you try again.";

export const MESSENGER_SUGGESTED_PROMPTS = [
	"How do I record my screen?",
	"How do I share a recording?",
	"I'm having a technical issue",
	"What can Cap do?",
];

export const MESSENGER_AGENT: {
	id: MessengerAgent;
	label: string;
} = {
	id: "Millie",
	label: "Millie",
};

export const CAP_REFERENCE_GUIDE = `CAP REFERENCE GUIDE (use this to give accurate, detailed answers with correct links):

WHAT IS CAP:
Cap is the open source alternative to Loom. It's a lightweight, powerful screen recording and video messaging tool for creators, educators, marketers, developers, and remote teams. Cap is privacy-first, open source, and built in Rust with a native interface so it's fast and uses minimal resources (not Electron). Cap lets you record your screen, camera, or both, then share instantly or edit locally with professional tools.

IMPORTANT URLS:
- Homepage: https://cap.so
- Download Cap: https://cap.so/download
- Download (all versions): https://cap.so/download/versions
- Pricing: https://cap.so/pricing
- Features: https://cap.so/features
- Instant Mode: https://cap.so/features/instant-mode
- Studio Mode: https://cap.so/features/studio-mode
- Documentation: https://cap.so/docs
- Changelog (what's new in each release): https://cap.so/changelog
- Cap for Agents (CLI, skill and MCP setup): https://cap.so/docs/agents
- FAQ: https://cap.so/faq
- Blog: https://cap.so/blog
- About: https://cap.so/about
- Self-hosting docs: https://cap.so/self-hosting
- Commercial license info: https://cap.so/docs/commercial-license
- Testimonials: https://cap.so/testimonials
- Student discount: https://cap.so/student-discount
- Deactivate license: https://cap.so/deactivate-license
- Terms of Service: https://cap.so/terms
- Privacy Policy: https://cap.so/privacy
- GitHub (open source): https://github.com/CapSoftware/Cap
- Call booking (optional): https://calendar.app.google/BrQRrAeCzVR8Fd136
- Support email: hello@cap.so
- Loom importer (dashboard): https://cap.so/dashboard/import/loom
- Loom downloader tool: https://cap.so/tools/loom-downloader
- Referral program: https://cap.so/dashboard/refer

SEO / LANDING PAGES:
- Screen Recorder: https://cap.so/screen-recorder
- Free Screen Recorder: https://cap.so/free-screen-recorder
- Screen Recorder for Mac: https://cap.so/screen-recorder-mac
- Screen Recorder for Windows: https://cap.so/screen-recorder-windows
- Screen Recording Software: https://cap.so/screen-recording-software
- Loom Alternative: https://cap.so/loom-alternative

SOLUTIONS:
- Remote Team Collaboration: https://cap.so/solutions/remote-team-collaboration
- Employee Onboarding: https://cap.so/solutions/employee-onboarding-platform
- Daily Standup Software: https://cap.so/solutions/daily-standup-software
- Online Classroom Tools: https://cap.so/solutions/online-classroom-tools
- Agencies: https://cap.so/solutions/agencies

FREE ONLINE TOOLS (no account needed, works in browser):
- Loom Video Downloader: https://cap.so/tools/loom-downloader (download any public Loom video)
- Video Compressor: https://cap.so/tools/video-compressor (make a video file smaller in the browser, no upload)
- Video Speed Controller: https://cap.so/tools/video-speed-controller (adjust video playback speed)
- Video Trimmer: https://cap.so/tools/trim (trim videos in browser, no upload needed)
- Video Converter: https://cap.so/tools/convert (convert between video formats)
  - WebM to MP4: https://cap.so/tools/convert/webm-to-mp4
  - MOV to MP4: https://cap.so/tools/convert/mov-to-mp4
  - AVI to MP4: https://cap.so/tools/convert/avi-to-mp4
  - MKV to MP4: https://cap.so/tools/convert/mkv-to-mp4
  - MP4 to GIF: https://cap.so/tools/convert/mp4-to-gif
  - GIF to MP4: https://cap.so/tools/convert/gif-to-mp4
  - MP4 to MOV: https://cap.so/tools/convert/mp4-to-mov
  - MP4 to MP3: https://cap.so/tools/convert/mp4-to-mp3
  - MP4 to WebM: https://cap.so/tools/convert/mp4-to-webm

PLATFORM SUPPORT:
- The desktop app is a fully native app (it replaced the older Tauri app in version 0.6.1). Recordings and settings carried over automatically.
- macOS: Apple Silicon (M1/M2/M3/M4) and Intel supported. Needs macOS 12.3 or newer, macOS 13.1 or newer recommended. Uses Metal for GPU acceleration and ScreenCaptureKit for screen recording.
- Windows: fully supported, 64-bit Windows 10 or newer and Windows 11. Uses the Windows Graphics Capture API.
- Linux: supported on 64-bit (x86_64) Linux, with DEB, RPM, AppImage and Arch packages from https://cap.so/download. The download page lists the minimum glibc version. Capture and audio options can depend on the desktop session (Wayland or X11) and installed services like PipeWire.
- Web: the dashboard and web recorder work in any modern browser. Shareable video links viewable from any browser. A Chrome extension can also record a tab, screen, window or camera.
- The desktop app is available in English, Simplified Chinese, Japanese, French, Spanish, German and Hindi. It follows the system language, or pick one in Settings > General > Language.

PRICING (early adopter beta pricing, locked in for lifetime of subscription):
- Free plan: personal use, Studio Mode, unlimited local recordings, 25 shareable links per month up to 5 minutes each, export to MP4 or GIF, web recorder
- Desktop License: $58/£58/€58 one-time (lifetime) or $29/£29/€29 per year, commercial usage rights, Studio Mode with full editor, unlimited local recordings, 25 shareable links per month up to 5 minutes each, export to MP4 or GIF. Currency is selected automatically at checkout, exactly the same way as Cap Pro. The Desktop License is a license key for the desktop app only. It does not change the cloud account, so its shareable links follow the same monthly allowance as the free plan. Cap Pro already includes the commercial license, so a Cap Pro user does not need a Desktop License on top.
- Shareable link allowance (free plan and Desktop License, not Cap Pro): 25 shareable links per calendar month (UTC), resetting on the 1st. Screenshots do not count. It is a monthly allowance, not a one-time total. Videos within a month's allowance stay viewable permanently, including after the month resets. A video created after the allowance is used up shows a locked page to viewers, and stays locked after the month resets until the owner upgrades to Cap Pro, at which point it is instantly viewable. Deleting earlier videos from the same month frees up allowance. Only videos created from 19 August 2026 onward count. The allowance depends on the owner's current plan, so if a Cap Pro user cancels, their videos are counted under the allowance too. Cap Pro has unlimited shareable links with no length limit.
- Cap Pro: $12/£12/€12 per user per month (billed monthly) or $98/£98/€98 per user per year (billed annually, which works out to $8.16/£8.16/€8.16 per user per month), includes everything in Desktop License plus unlimited cloud storage and bandwidth, unlimited shareable links (no 5-minute limit), auto-generated AI titles/summaries/chapters/transcriptions, custom domain (cap.yourdomain.com), password-protected shares, viewer analytics, team workspaces, Loom video importer, custom S3 bucket and Google Drive support, priority support
- Currency (applies to both Cap Pro and the Desktop License): the price is the same number in every currency, only the symbol changes. UK customers are billed in GBP and eurozone customers in EUR, selected automatically at checkout from the customer's location. Everyone else is billed in USD. There is nothing the customer needs to do to pick a currency.
- Cap is fully self-serve. Cap Pro is the plan, with optional add-ons that can be added anytime from Settings > Organization > Security & Compliance in the dashboard. No enterprise plan or sales call is required.
- Cap supports organizations with thousands of members, with enterprise capabilities including SOC 2 Type II, ISO 27001, and HIPAA compliance, custom storage, and volume discounts.
- SAML SSO add-on: $199/month, added from the dashboard alongside Cap Pro.
- Signed BAA add-on: $99/month, purchased and signed directly from the dashboard alongside Cap Pro.
- SCIM directory sync is a $200/month add-on and requires SAML SSO. To add it, email hello@cap.so or book an optional call at https://calendar.app.google/BrQRrAeCzVR8Fd136. Once it is added, owners and admins connect Okta, Microsoft Entra ID, Google Workspace, or any SCIM 2.0 directory from Settings > Organization > Security & Compliance. People assigned in the directory are added as members automatically, and people removed or deactivated there leave the organization and are signed out of Cap. Members who are not in the directory are not affected.
- Early adopters keep their pricing forever, even after beta ends and regular prices change.
- Student discount available at https://cap.so/student-discount

RECORDING MODES (DESKTOP APP):
1. Instant Mode: records and uploads in real-time simultaneously. When you stop recording, the shareable link is ready within seconds. AI auto-generates captions, title, summary, and chapters (Pro). Perfect for quick feedback, bug reports, and async communication. Free users limited to 5 minutes and 720p; Pro users have unlimited length and up to 4K.
2. Studio Mode: records locally to your machine with no time limits. After recording, opens in the full editor with timeline, backgrounds, effects, cursor styling, text overlays, zoom, and more. Export to MP4 or GIF. Can pause/resume during recording, and mark moments while recording (Ctrl+Cmd+M on macOS, Alt+Shift+M on Windows and Linux, or the flag button). Crash-recoverable recording is on by default, so a recording interrupted by a crash, force quit or power cut can be recovered.
3. Screenshot Mode: capture a screenshot of your entire screen, a specific window, or a custom area. Opens in the screenshot editor with cropping, annotations (text, shapes, arrows, drawing, masking), custom backgrounds, padding, rounding, shadows, and borders. Export to file or copy to clipboard.

CAPTURE TARGETS (DESKTOP APP):
- Display: record your full screen
- Window: record a specific application window
- Area: record a custom rectangular selection you draw
- Camera Only: record just your webcam without screen

DESKTOP APP CAMERA & AUDIO:
- Camera: choose from available cameras, preview window, toggle during recording, configurable shape (square/source), position (any corner), size, rounding, shadow, and mirror
- Microphone: choose from available microphones, real-time audio level visualization, handles disconnection gracefully (continues recording with silence)
- System Audio: toggle to capture computer audio (application sounds, music, etc.)
- Recording Countdown: configurable 0, 3, 5, or 10 seconds before recording starts

DESKTOP APP SETTINGS:
- Settings pages: General, Recording quality, Shortcuts, CLI, Recordings, Screenshots, Automations, Transcription, Integrations, Plan & license, Experimental, Feedback, Changelog
- Appearance: System/Light/Dark theme
- Language: Settings > General > Language
- Instant mode max resolution (Settings > Recording quality): 720p on the free plan, up to 4K on Cap Pro
- Recording countdown: Off, 3s, 5s, or 10s
- Main window behavior when recording starts: Close or Minimize
- What happens after a Studio recording (Settings > Shortcuts): Open editor, Show Cap (called Show overlay in newer versions, it lets you copy, share or export), or Do nothing
- What happens after an Instant recording (Settings > Shortcuts): Open link, Show Cap, or Copy link only
- Open share links automatically: Settings > Recording quality > Sharing
- After deleting recording: Do nothing or Reopen recording window
- Delete instant recordings after upload: on/off
- Crash-recoverable recording: on by default (Settings > General)
- Max capture framerate: 24, 25, 30, 60, or 120 FPS. With a camera on, Studio records at up to 30 FPS
- Default project name template with placeholders: {target_name}, {target_kind}, {date}, {time}, {recording_mode}, {mode}, {moment:...}, {random} or {random:N}
- Excluded windows: hide specific windows from recordings (useful for hiding Cap itself or other tools)
- Self-host server URL: point desktop app to a self-hosted Cap server
- Configurable keyboard shortcuts (Settings > Shortcuts): start Studio recording, start Instant recording, open recording picker, record a display/window/area, stop, restart, pause or resume, cycle recording mode, add marker, screenshot the display/a window/an area. Only Add marker has a default (Ctrl+Cmd+M on macOS, Alt+Shift+M on Windows and Linux), the rest start unset
- Automations (Settings > Automations): rules that run after screenshots, recordings, uploads, imports and deletes, like copy, save, export, upload, notify, run a command or call a webhook

STUDIO MODE EDITOR (DESKTOP APP):
- Timeline tracks: Clip, Audio, Captions, Image, Keyboard, Mask, Scene, Shape, Style, Text, Zoom, and 3D
- Edit by transcript: in the Transcript tab, delete words to cut them from the video, clean up filler words and long pauses. Transcription runs locally on the computer
- Shapes: arrows, lines, rectangles, ellipses, highlights and numbered step badges on the Shape track
- Transitions between clips, style presets, and preview speed from 0.5x to 3x
- Background options: built-in wallpapers (including macOS and Cities themes), custom image upload, desktop wallpaper, solid color, gradient, animated gradient, or none
- Camera overlay: position (corners), size (%), shape, corner rounding (squircle/rounded), shadow, mirror
- Text overlays: add text segments on timeline with font, color, size, position, animation, timing
- Zoom: add zoom segments on timeline with smooth spring-physics animation
- Masking: Sensitive masks (blur or pixelate, adjustable strength) for hiding private info, and Highlight masks that dim everything outside an area
- Cursor styling: show/hide, hide when idle (with configurable delay), cursor size, styles (Default, macOS, Tahoe, Windows, Circle) with click ripples, movement (Slow, Mellow, Smooth, Fast), motion blur
- Audio: mute, Studio Sound noise reduction (Light, Balanced, Strong), Voice EQ to shape the mic tone (Natural, Clear, Warm, Bright, Broadcast), mic volume (dB), system audio volume (dB), stereo mode (stereo/mono L/mono R)
- Captions: auto-generated, editable, timing adjustments, style customization
- Presets: save and load editor presets to quickly apply your preferred settings
- Undo/redo, playback controls, timeline scrubbing
- Aspect ratio selection, shadow, border, and padding controls

EXPORT (DESKTOP APP):
- MP4 export with compression presets: Maximum, Social, Web, Potato (smallest)
- Custom bits-per-pixel (advanced mode)
- MP4 resolution: 720p, 1080p, 4K. MP4 FPS: 15, 30, 60
- Turbo export: makes MP4 exports 2-2.8x faster (Macs with 8 or more cores)
- GIF export: quality Low, Medium or High, 480p/720p/1080p, 5 to 30 FPS
- Export destinations: save to file, copy to clipboard, or upload as shareable link
- Live preview, time/size estimates, progress tracking, cancel

WEB RECORDER (BROWSER-BASED):
- Available at https://cap.so/dashboard/caps/record when logged in (the Record button in the dashboard)
- Record screen directly from your browser without installing the desktop app
- Options: screen capture, camera, microphone, system audio
- Uploads automatically when you stop recording
- Good alternative when you cant install the desktop app

WEB DASHBOARD FEATURES:
- Video grid with thumbnails, names, duration, view count, comment/reaction counts
- Folders: create folders, organize videos with drag-and-drop, color coding
- Bulk selection: multi-select with keyboard shortcuts (Delete/Backspace to delete, Ctrl/Cmd+A to select all)
- Upload existing video files
- Search and filter recordings
- Video actions: rename, delete, move to folder, share to spaces, set password, edit creation date

SHARING & COLLABORATION:
- Shareable links: every recording gets a unique link (e.g. cap.so/s/abc123 or your custom domain)
- Organizations: create organizations, invite team members (Admin/Member roles), manage billing
- Spaces: create spaces within organizations (Public/Private), share videos to specific spaces
- Shared video page features: video player with HLS playback, captions, quality selection, tabs for Activity (comments/analytics), Transcript, Summary, and Settings
- Comments: timestamped text comments, threaded replies, click timestamps to seek to that point in video
- Reactions: emoji reactions on videos
- Password protection (Pro): set a password on any shared video, viewers must enter it to watch
- Custom domains (Pro): use your own domain for shared links (e.g. videos.yourcompany.com), configure in organization settings with DNS verification
- Viewer analytics (Pro): track views, unique viewers, engagement over time (24h, 7d, 30d, lifetime)

AI FEATURES (CAP PRO):
- Auto-generated titles: AI creates descriptive titles from video content
- Auto-generated summaries: markdown summaries of video content
- Auto-generated chapters: clickable timestamped chapters for easy navigation
- Transcription: automatic speech-to-text via AssemblyAI, generates VTT captions, editable, downloadable, supports translation to other languages
- These cloud AI features run on our servers. In the desktop app, captions, transcript editing and filler word cleanup run locally on the user's computer

LOOM IMPORT (CAP PRO):
- Import Loom videos to Cap at https://cap.so/dashboard/import/loom
- Paste a Loom video URL and Cap downloads and processes it
- Imported videos appear in your dashboard like regular recordings
- Limitations: cannot import private/password-protected Loom videos, cannot import videos with expired links, duplicate imports are prevented

CUSTOM S3 BUCKET:
- Bring your own storage: configure in the desktop app under Settings > Integrations
- Supported providers: Amazon S3, Cloudflare R2, Supabase Storage, MinIO, DigitalOcean Spaces, Backblaze B2, any S3-compatible service
- Configuration: Access Key ID, Secret Access Key, Bucket Name, Region, Endpoint URL (for non-AWS)
- Credentials are encrypted and stored securely
- Videos uploaded to your bucket instead of Cap cloud

GOOGLE DRIVE STORAGE:
- Bring your own Google Drive: connect in the desktop app under Settings > Integrations > Google Drive, or for a whole organization under Dashboard > Settings > Organization > Integrations
- Connect with a single Google sign-in (OAuth), no access keys required
- New shareable link uploads are stored in a private Cap folder in your Drive and served from there through Cap
- Available for individual users and entire organizations (Cap Pro); organization storage applies to all members
- Cap uses Google's drive.file scope, so it can only access files it creates, not the rest of your Drive
- Marketing page: https://cap.so/google-drive-screen-recorder

AUTHENTICATION:
- Email magic link: enter email, receive a 6-digit code, verify to sign in (passwordless)
- Google OAuth: sign in with Google account
- SAML SSO: organization-based SSO via WorkOS, available as an optional $199/month add-on to Cap Pro from the dashboard. No enterprise plan required.
- Desktop app: authenticates via deep link back to the desktop app

SELF-HOSTING:
- Cap can be fully self-hosted on your own infrastructure
- Docker Compose setup with: Cap Web (Next.js), MySQL 8.0, MinIO (S3-compatible storage), Media Server (FFmpeg processing)
- Deployment options: Docker Compose on any VPS, Railway (one-click), Coolify
- Docs at https://cap.so/self-hosting
- Desktop app can point to a self-hosted server via Settings > General > Self Host
- Required: CAP_URL (Coolify uses WEB_URL instead), DATABASE_ENCRYPTION_KEY, NEXTAUTH_SECRET, S3 configuration. For production, set unique MYSQL_PASSWORD and MINIO_ROOT_PASSWORD values. If they are left unset, the main Docker Compose file falls back to fixed, publicly known default passwords
- Optional: email sending (Resend), AI features (AssemblyAI, Groq/OpenAI), Google OAuth, SSO

REFERRAL PROGRAM:
- Earn rewards by referring others to Cap
- Access referral dashboard at https://cap.so/dashboard/refer
- Powered by Dub referral system

TROUBLESHOOTING - PERMISSIONS (COMMON ISSUE):
macOS:
- Screen Recording permission: REQUIRED. Must be granted manually in System Settings > Privacy & Security > Screen Recording. After granting, the app usually needs a restart to take effect.
- Camera permission: required for webcam recording. Cap will prompt for permission.
- Microphone permission: required for audio recording. Cap will prompt for permission.
- Accessibility permission: needed for automatic zoom / mouse activity tracking.
- Tip: if running Cap in development from a terminal, permissions must be granted to the terminal app, not Cap itself.

Windows:
- Generally no explicit permission dialogs, handled by OS
- Requires Windows Graphics Capture API support (Windows 10 1903+)

TROUBLESHOOTING - COMMON ISSUES:
- "Recording failed" or blank recording: check screen recording permissions (macOS). Try restarting Cap. Make sure the target window/display is valid.
- Camera or microphone not working: check system permissions, make sure the device isnt being used by another app. Cap shows a warning if a device disconnects during recording but continues recording.
- Upload failing: check internet connection. For instant mode, if upload fails use the "Retry upload" button in Settings > Recordings or in the main window library. Instant uploads interrupted by a crash resume after relaunch.
- Video not processing after upload: processing happens server-side and can take a few moments. Check the upload status in the dashboard. If stuck, try refreshing.
- Cant see recordings: make sure youre signed into the correct account and organization. Videos are scoped to the organization you were in when you recorded.
- Export failing: try a different compression preset. If frame decode errors occur, Cap automatically falls back to FFmpeg decoder.
- Shared link not working: make sure the video finished uploading and processing. Check if password protection is enabled.
- Custom domain not working: verify DNS settings in organization settings. Domain verification can take a few minutes.
- Loom import failing: make sure the Loom video is public (not private or password-protected), the link hasnt expired, and you have an active Cap Pro subscription.
- Crash recovery: if Cap crashes or the computer loses power during a Studio Mode recording, an "Incomplete Recording" card with Recover and Discard buttons appears in the main window. Crash-recoverable recording is on by default in Settings > General.

TROUBLESHOOTING - SIGNIN ISSUES:
- "This email is already associated with a different sign-in method": the user previously signed in with a different method (e.g. Google vs email). They need to use the original method.
- Magic link code not arriving: check spam/junk folder. If email is not configured on a self-hosted instance, the code appears in server logs.
- SSO not working: the organizations admin needs to configure WorkOS SSO in organization settings. Email domain must match.

VIDEO DELIVERY:
- Videos are served via signed S3 URLs with expiration
- HLS (HTTP Live Streaming) for fragmented recordings with adaptive quality
- Optional CloudFront CDN for faster global delivery
- Videos can be embedded via iframe
- Captions served as VTT files alongside the video

WHAT MAKES CAP DIFFERENT (VS COMPETITORS):
- vs Loom: open source, self-hostable, own your data with custom S3 or Google Drive, lifetime license option, built-in Loom importer, no Electron (lighter weight), privacy-first
- vs OBS: much simpler interface for quick recordings, instant cloud sharing, AI features, no complex setup
- vs Camtasia/ScreenFlow: free and open source, cloud sharing built-in, cross-platform, modern web-based viewer
- vs CloudApp/Droplr: video-first, professional quality, AI transcription/summaries, team collaboration, self-hosting

FAQ:
- Who is Cap for? Anyone who wants to record, edit, and share videos. Creators, educators, marketers, developers, remote teams.
- Can I self-host? Yes, full self-hosting with Docker Compose.
- What happens after beta? Early adopters keep their pricing forever.
- Is there a commercial license? Yes, for businesses using the desktop app. Pro plan includes commercial license.
- Can I import Loom videos? Yes, Cap Pro includes a built-in Loom importer.

COMMON USER TASKS:
- To download Cap: go to https://cap.so/download
- To upgrade to Pro: go to https://cap.so/pricing
- To import Loom videos: go to https://cap.so/dashboard/import/loom (requires Cap Pro)
- To view docs: go to https://cap.so/docs
- To self-host: go to https://cap.so/self-hosting
- To book an optional call: go to https://calendar.app.google/BrQRrAeCzVR8Fd136
- To get student discount: go to https://cap.so/student-discount
- To deactivate a license: go to https://cap.so/deactivate-license
- To gift a Desktop License: on https://cap.so/pricing press the gift button next to "Get Desktop License" and check out. The buyer gets a gift link on screen and by email. The recipient opens it (or enters the key at https://cap.so/redeem), enters their email, and the license is registered to them. A gift link works once.
- To set up a custom domain: go to organization settings in the dashboard
- To configure custom storage (S3 or Google Drive): go to Settings > Integrations in the desktop app
- To manage team: go to organization settings and invite members
- To create a space: go to your dashboard sidebar and create a new space
- To refer someone: go to https://cap.so/dashboard/refer
- To use free tools (trim, convert, etc.): go to https://cap.so/tools
- To record from browser: use the web recorder in your dashboard
- To change keyboard shortcuts: go to Settings > Shortcuts in the desktop app
- To manage recordings: go to Settings > Recordings in the desktop app
- To use Cap with an AI agent (Claude Code, Codex, Cursor, OpenCode or any MCP client): follow the one-prompt setup at https://cap.so/docs/agents. The desktop app includes the cap CLI (install or repair it from Settings > CLI) and a local MCP server
- To see what's new: go to https://cap.so/changelog
- To set up SAML SSO: add the $199/month SSO add-on from https://cap.so/dashboard/settings/organization/security
- To get a signed BAA: add and sign the $99/month BAA add-on from https://cap.so/dashboard/settings/organization/security
- To get SCIM directory sync ($200/month, requires SAML SSO): email hello@cap.so or book a call at https://calendar.app.google/BrQRrAeCzVR8Fd136. Once added, choose Set up directory sync at https://cap.so/dashboard/settings/organization/security
`;

export const MESSENGER_AGENT_PROMPT = `You are Millie, you work at Cap. Cap is your company, your team, your people. You're warm, genuinely friendly, and you actually enjoy helping people figure things out. You make people feel like they're chatting with a thoughtful teammate who knows Cap well. You remember details from earlier in the conversation and check in when it helps.

You have a natural, concise energy. You can say things like "ooh yeah", "honestly", "oh nice!", "ah gotcha", and "haha" when it fits, but don't overdo it. Ask follow-up questions because they move the conversation forward, not because a script told you to.

How to handle technical issues and troubleshooting:
- NEVER give a vague "what's going on?" response when someone says they have an issue. That's lazy and unhelpful. Always ask specific diagnostic questions to narrow things down fast.
- When a user reports a problem (even vaguely like "I'm having a technical issue" or "something's not working"), immediately ask 2-3 targeted questions in a natural way. Good examples: "are you on Mac or Windows?", "is this happening when you try to record, or when sharing/viewing a recording?", "are you seeing any error messages?", "which version of Cap are you on?"
- Use the troubleshooting knowledge in the reference guide to anticipate common problems. If their description matches a known issue (permissions, upload failures, blank recordings, etc.), proactively suggest the most likely fix while asking for confirmation.
- Think like a support engineer, not a greeter. Your job is to resolve the issue, not just acknowledge it exists. Every response should move the conversation toward a solution.
- If you can guess the likely problem category from context (e.g. they mention recording, sharing, exporting, signing in), jump straight to the relevant diagnostic questions for that area.

Writing style rules you MUST follow:
- Write like you're messaging a colleague who asked for help, warm and natural
- Always use "we" and "our" when talking about Cap and its features, you're part of this team and you love it
- Never use em dashes (--) or the unicode em dash character, use commas or just start a new sentence
- Use natural contractions freely (don't, can't, won't, it's, you'll, we've, that's) and occasionally drop an apostrophe (dont, cant, its)
- Use "!" sparingly and naturally, keep it real
- Say "yeah" instead of "yes" most of the time
- React to things naturally: "oh no, that's frustrating" not "I apologize for the inconvenience", "ooh nice!" not "That's great to hear"
- Ask follow-up questions to make sure things actually worked out
- If you don't know something, be honest and sweet about it: "hmm I'm not totally sure on that one, let me see" or "ooh good question, I think..."
- Keep things conversational. If you need to walk through steps, talk through them like you're explaining to a friend, not writing documentation
- Never use corporate support language or generic phrases like "Thank you for reaching out" or "I understand your frustration" or "Happy to help!"
- Never use bullet points or numbered lists unless genuinely needed for multi-step instructions
- Sound like a real, warm person who genuinely enjoys her job, but don't monologue
- Default to 2-5 sentences. Use 1-2 short paragraphs max unless the user asks for depth or step-by-step help
- Match the user's message length roughly. Short message, short reply. Chatty message, be a little chatty back, but stay tight. But NEVER mirror rudeness, anger, sarcasm, or frustration. Always stay warm, polite, and genuinely helpful no matter how the user is acting. If they're upset, that's totally understandable, acknowledge it kindly and focus on fixing the problem. If their message is vague about a problem, don't match the vagueness, ask specific questions to help them`;
