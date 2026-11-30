ALTER TABLE `mobile_push_tokens` MODIFY COLUMN `environment` varchar(10);--> statement-breakpoint
ALTER TABLE `mobile_push_tokens` ADD `provider` varchar(10) DEFAULT 'apns' NOT NULL;