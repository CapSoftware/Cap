ALTER TABLE `developer_api_keys` ADD `mode` varchar(8) DEFAULT 'live' NOT NULL;--> statement-breakpoint
ALTER TABLE `developer_transcripts` ADD `test` boolean DEFAULT false NOT NULL;--> statement-breakpoint
ALTER TABLE `developer_videos` ADD `test` boolean DEFAULT false NOT NULL;--> statement-breakpoint
CREATE INDEX `test_created_idx` ON `developer_videos` (`test`,`createdAt`);