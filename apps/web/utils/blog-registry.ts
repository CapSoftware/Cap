import { howToRecordAGoogleMeetContent } from "../content/blog-content/how-to-record-a-google-meet";
import { howToRecordAPresentationOnPowerpointContent } from "../content/blog-content/how-to-record-a-presentation-on-powerpoint";
import { howToRecordATeamsMeetingContent } from "../content/blog-content/how-to-record-a-teams-meeting";
import { howToRecordAVideoOnPcContent } from "../content/blog-content/how-to-record-a-video-on-pc";
import { howToRecordAZoomMeetingContent } from "../content/blog-content/how-to-record-a-zoom-meeting";
import { howToRecordSoftwareTutorialsContent } from "../content/blog-content/how-to-record-software-tutorials";
import { howToScreenRecordOnMacContent } from "../content/blog-content/how-to-screen-record-on-mac";
import { howToScreenRecordOnWindowsContent } from "../content/blog-content/how-to-screen-record-on-windows";
import { recordScreenMacContent } from "../content/blog-content/record-screen-mac-system-audio";
import { whereToFindTeamsRecordingsContent } from "../content/blog-content/where-to-find-teams-recordings";
import { recordScreenWindowsContent } from "../content/blog-content/windows-11-record-screen-system-audio-no-stereo-mix";

export const INTERACTIVE_BLOG_REGISTRY = {
	[howToRecordAGoogleMeetContent.slug]: howToRecordAGoogleMeetContent,
	[howToRecordAPresentationOnPowerpointContent.slug]:
		howToRecordAPresentationOnPowerpointContent,
	[howToRecordATeamsMeetingContent.slug]: howToRecordATeamsMeetingContent,
	[howToRecordAZoomMeetingContent.slug]: howToRecordAZoomMeetingContent,
	[howToRecordAVideoOnPcContent.slug]: howToRecordAVideoOnPcContent,
	[howToRecordSoftwareTutorialsContent.slug]:
		howToRecordSoftwareTutorialsContent,
	[howToScreenRecordOnMacContent.slug]: howToScreenRecordOnMacContent,
	[howToScreenRecordOnWindowsContent.slug]: howToScreenRecordOnWindowsContent,
	[recordScreenMacContent.slug]: recordScreenMacContent,
	[recordScreenWindowsContent.slug]: recordScreenWindowsContent,
	[whereToFindTeamsRecordingsContent.slug]: whereToFindTeamsRecordingsContent,
} as const;

export type InteractiveBlogSlug = keyof typeof INTERACTIVE_BLOG_REGISTRY;

export function getInteractiveBlogContent(slug: string) {
	const content = INTERACTIVE_BLOG_REGISTRY[slug as InteractiveBlogSlug];
	if (!content) {
		throw new Error(`No interactive blog content found for slug: ${slug}`);
	}
	return content;
}

export function isInteractiveBlogPost(
	slug: string | number,
): slug is InteractiveBlogSlug {
	return typeof slug === "string" && slug in INTERACTIVE_BLOG_REGISTRY;
}

export function getAllInteractiveBlogPosts() {
	return Object.values(INTERACTIVE_BLOG_REGISTRY);
}
