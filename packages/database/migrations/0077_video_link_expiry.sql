ALTER TABLE `videos` ADD `linkExpiresAt` timestamp;--> statement-breakpoint
ALTER TABLE `videos` ADD `linkExpiryAction` varchar(16);--> statement-breakpoint
ALTER TABLE `videos` ADD `linkExpiredAt` timestamp;--> statement-breakpoint
CREATE INDEX `link_expires_at_idx` ON `videos` (`linkExpiresAt`);