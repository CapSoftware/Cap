import { serverEnv } from "@cap/env";
import type { Organisation } from "@cap/web-domain";
import { findSlackUserIdByEmail, postSlackMessage } from "./client";
import {
	getSlackInstallationToken,
	listSlackInstallations,
} from "./installations";

const escapeSlackText = (value: string) =>
	value.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

export const buildFirstViewSlackMessage = ({
	videoName,
	videoUrl,
	viewerName,
}: {
	videoName: string;
	videoUrl: string;
	viewerName: string;
}) => {
	const title = escapeSlackText(videoName);
	const viewer = escapeSlackText(viewerName);
	return {
		text: `Your Cap "${title}" just got its first view from ${viewer}`,
		blocks: [
			{
				type: "section",
				text: {
					type: "mrkdwn",
					text: `Your Cap *<${videoUrl}|${title}>* just got its first view from *${viewer}*`,
				},
			},
		],
	};
};

export const sendFirstViewSlackMessage = async ({
	organizationId,
	ownerEmail,
	videoName,
	videoUrl,
	viewerName,
	fetchImpl = fetch,
}: {
	organizationId: Organisation.OrganisationId;
	ownerEmail: string;
	videoName: string;
	videoUrl: string;
	viewerName: string;
	fetchImpl?: typeof fetch;
}) => {
	if (!serverEnv().SLACK_MESSAGES_ENABLED) return;
	const installations = await listSlackInstallations(organizationId);
	const message = buildFirstViewSlackMessage({
		videoName,
		videoUrl,
		viewerName,
	});
	await Promise.all(
		installations
			.filter((installation) => installation.canSendMessages)
			.map(async (installation) => {
				try {
					const token = await getSlackInstallationToken(installation.teamId);
					if (!token) return;
					const slackUserId = await findSlackUserIdByEmail({
						token,
						email: ownerEmail,
						fetchImpl,
					});
					if (!slackUserId) return;
					await postSlackMessage({
						token,
						channel: slackUserId,
						...message,
						fetchImpl,
					});
				} catch (error) {
					const reason =
						error instanceof Error ? error.message : "Unknown error";
					console.error("[slack] First view message failed", reason);
				}
			}),
	);
};
