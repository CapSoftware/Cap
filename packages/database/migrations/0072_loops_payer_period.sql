ALTER TABLE `loops_sync_jobs` ADD `payerSubscriptionId` varchar(255);--> statement-breakpoint
ALTER TABLE `loops_sync_jobs` ADD `payerPaidAt` datetime;--> statement-breakpoint
ALTER TABLE `loops_sync_jobs` ADD `payerRenewsAt` datetime;--> statement-breakpoint
ALTER TABLE `loops_sync_jobs` ADD `payerRevision` int;-- probe
