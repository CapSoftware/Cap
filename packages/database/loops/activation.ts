import { placeholders } from "./sql";

export const legacyActivationQuery = `
	SELECT
		EXISTS(SELECT 1 FROM videos WHERE ownerId = ? LIMIT 1) AS hasVideo,
		EXISTS(SELECT 1 FROM videos WHERE ownerId = ? AND public = 1 LIMIT 1) AS hasSharedVideo
`;

export const batchLegacyActivationQuery = (users: number) => `
	SELECT
		u.id AS userId,
		EXISTS(SELECT 1 FROM videos WHERE ownerId = u.id LIMIT 1) AS hasVideo,
		EXISTS(SELECT 1 FROM videos WHERE ownerId = u.id AND public = 1 LIMIT 1) AS hasSharedVideo
	FROM users u
	WHERE u.id IN (${placeholders(users)})
`;

export const completedVideo = `u.video_id IS NULL
			AND v.duration > 0
			AND (j.state = 'verified' OR (j.video_id IS NULL AND (
				(JSON_TYPE(JSON_EXTRACT(v.source, '$.outputKey')) = 'STRING'
				AND NULLIF(JSON_UNQUOTE(JSON_EXTRACT(v.source, '$.outputKey')), '') IS NOT NULL)
				OR v.jobStatus = 'COMPLETE'
			)))`;

const activationSignals = `
		MAX(CASE WHEN u.video_id IS NOT NULL OR (j.video_id IS NOT NULL AND j.state <> 'verified') THEN 1 ELSE 0 END) AS hasPendingUpload,
		MAX(CASE WHEN ${completedVideo} THEN 1 ELSE 0 END) AS hasVideo,
		MAX(CASE WHEN ${completedVideo} AND v.firstViewEmailSentAt IS NOT NULL THEN 1 ELSE 0 END) AS hasSharedVideo,
		MAX(GREATEST(DATE_ADD(v.createdAt, INTERVAL 5 MINUTE), COALESCE(v.firstViewEmailSentAt, v.createdAt))) AS lastActivationNotificationAt,
		MIN(CASE WHEN ${completedVideo} THEN v.createdAt END) AS firstVideoAt,
		MAX(CASE WHEN ${completedVideo} THEN CONCAT(DATE_FORMAT(v.createdAt, '%Y%m%d%H%i%s'), v.id) END) AS latestVideoKey,
		MAX(CASE WHEN v.firstViewEmailSentAt IS NOT NULL THEN 1 ELSE 0 END) AS hasOutsideView
	FROM videos v
	LEFT JOIN video_uploads u ON u.video_id = v.id
	LEFT JOIN video_processing_jobs j ON j.video_id = v.id`;

export const activationQuery = `
	SELECT ${activationSignals}
	WHERE v.ownerId = ? AND v.isScreenshot = 0 AND v.isNote = 0
`;

export const batchActivationQuery = (users: number) => `
	SELECT v.ownerId AS userId, ${activationSignals}
	WHERE v.ownerId IN (${placeholders(users)}) AND v.isScreenshot = 0 AND v.isNote = 0
	GROUP BY v.ownerId
`;

export const latestVideoId = (key: string | null | undefined) =>
	key && key.length > 14 ? key.slice(14) : null;

export const batchTeamQuery = (users: number) => `
	SELECT DISTINCT o.ownerId AS userId
	FROM organizations o
	WHERE o.ownerId IN (${placeholders(users)})
		AND o.tombstoneAt IS NULL
		AND (
			EXISTS(SELECT 1 FROM organization_members m WHERE m.organizationId = o.id AND m.userId <> o.ownerId)
			OR EXISTS(SELECT 1 FROM organization_invites i WHERE i.organizationId = o.id)
		)
`;
