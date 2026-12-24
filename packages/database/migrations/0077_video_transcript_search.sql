CREATE TABLE `video_transcript_search` (
	`videoId` varchar(15) NOT NULL,
	`organizationId` varchar(15) NOT NULL,
	`tokens` mediumtext NOT NULL,
	`sealed` mediumtext NOT NULL,
	`updatedAt` timestamp NOT NULL DEFAULT (now()) ON UPDATE CURRENT_TIMESTAMP,
	CONSTRAINT `video_transcript_search_videoId` PRIMARY KEY(`videoId`)
);
