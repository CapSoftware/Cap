CREATE TABLE `organization_seat_requests` (
	`id` varchar(15) NOT NULL,
	`organizationId` varchar(15) NOT NULL,
	`userId` varchar(15) NOT NULL,
	`status` varchar(16) NOT NULL DEFAULT 'pending',
	`requestedAt` timestamp NOT NULL DEFAULT (now()),
	`notifiedAt` timestamp,
	`decidedByUserId` varchar(15),
	`decidedAt` timestamp,
	`seatAdded` boolean NOT NULL DEFAULT false,
	`createdAt` timestamp NOT NULL DEFAULT (now()),
	`updatedAt` timestamp NOT NULL DEFAULT (now()) ON UPDATE CURRENT_TIMESTAMP,
	CONSTRAINT `organization_seat_requests_id` PRIMARY KEY(`id`),
	CONSTRAINT `seat_request_org_user_idx` UNIQUE(`organizationId`,`userId`)
);
--> statement-breakpoint
CREATE INDEX `seat_request_org_status_idx` ON `organization_seat_requests` (`organizationId`,`status`,`requestedAt`);