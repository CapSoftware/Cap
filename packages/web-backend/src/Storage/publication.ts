import { Context } from "effect";
import type { DbClient } from "../Database.ts";

export class DrivePublicationStorage extends Context.Reference<DrivePublicationStorage>()(
	"@cap/web-backend/DrivePublicationStorage",
	{ defaultValue: (): DbClient | undefined => undefined },
) {}
