CREATE TABLE `organization_join_requests` (
	`id` varchar(15) NOT NULL,
	`organizationId` varchar(15) NOT NULL,
	`userId` varchar(15) NOT NULL,
	`status` varchar(16) NOT NULL DEFAULT 'pending',
	`decidedByUserId` varchar(15),
	`decidedAt` timestamp,
	`createdAt` timestamp NOT NULL DEFAULT (now()),
	`updatedAt` timestamp NOT NULL DEFAULT (now()) ON UPDATE CURRENT_TIMESTAMP,
	CONSTRAINT `organization_join_requests_id` PRIMARY KEY(`id`),
	CONSTRAINT `join_request_org_user_idx` UNIQUE(`organizationId`,`userId`)
);
--> statement-breakpoint
ALTER TABLE `organizations` ADD `discoveryDomain` varchar(255);--> statement-breakpoint
ALTER TABLE `organizations` ADD `discoveryAutoApprove` boolean DEFAULT false NOT NULL;--> statement-breakpoint
ALTER TABLE `organizations` ADD `discoveryEnabledByUserId` varchar(15);--> statement-breakpoint
ALTER TABLE `organizations` ADD `discoveryEnabledAt` timestamp;--> statement-breakpoint
CREATE INDEX `join_request_org_status_idx` ON `organization_join_requests` (`organizationId`,`status`);--> statement-breakpoint
CREATE INDEX `discovery_domain_idx` ON `organizations` (`discoveryDomain`);