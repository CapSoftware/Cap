ALTER TABLE `mcp_oauth_codes` ADD `scope` varchar(255) DEFAULT 'caps:read' NOT NULL;--> statement-breakpoint
ALTER TABLE `mcp_oauth_tokens` ADD `scope` varchar(255) DEFAULT 'caps:read' NOT NULL;