CREATE TABLE `payment_recoveries` (
	`invoiceId` varchar(255) NOT NULL,
	`userId` varchar(15) NOT NULL,
	`customerId` varchar(255) NOT NULL,
	`subscriptionId` varchar(255),
	`firstFailedAt` datetime NOT NULL,
	`nextStepAt` datetime,
	`firstSentAt` datetime,
	`reminderSentAt` datetime,
	`finalSentAt` datetime,
	`leaseUntil` datetime,
	`clicks` int NOT NULL DEFAULT 0,
	`lastClickedAt` datetime,
	`recoveredAt` datetime,
	`recoveredAfterStep` varchar(16),
	`closedAt` datetime,
	`createdAt` timestamp NOT NULL DEFAULT (now()),
	CONSTRAINT `payment_recoveries_invoiceId` PRIMARY KEY(`invoiceId`)
);
--> statement-breakpoint
CREATE INDEX `payment_recovery_next_step_idx` ON `payment_recoveries` (`nextStepAt`);--> statement-breakpoint
CREATE INDEX `payment_recovery_user_idx` ON `payment_recoveries` (`userId`);