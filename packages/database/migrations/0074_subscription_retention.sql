CREATE TABLE `subscription_retention` (
	`userId` varchar(15) NOT NULL,
	`discountOfferedAt` timestamp,
	`discountClaimedAt` timestamp,
	`discountRedeemedAt` timestamp,
	`discountCouponId` varchar(64),
	`pauseSubscriptionId` varchar(255),
	`pauseStartsAt` timestamp,
	`pauseResumesAt` timestamp,
	`pauseReminderSentAt` timestamp,
	`createdAt` timestamp NOT NULL DEFAULT (now()),
	`updatedAt` timestamp NOT NULL DEFAULT (now()) ON UPDATE CURRENT_TIMESTAMP,
	CONSTRAINT `subscription_retention_userId` PRIMARY KEY(`userId`)
);
--> statement-breakpoint
CREATE INDEX `subscription_retention_pause_reminder_idx` ON `subscription_retention` (`pauseReminderSentAt`,`pauseResumesAt`);