CREATE TABLE `checkout_recovery_emails` (
	`userId` varchar(15) NOT NULL,
	`checkoutSessionId` varchar(255) NOT NULL,
	`sentAt` datetime NOT NULL,
	CONSTRAINT `checkout_recovery_emails_userId` PRIMARY KEY(`userId`)
);
