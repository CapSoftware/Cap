"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { nanoId } from "@cap/database/helpers";
import {
	organizationMembers,
	organizations,
	users,
} from "@cap/database/schema";
import { S3Buckets } from "@cap/web-backend";
import { ImageUpload, Organisation, type User } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { Effect, Option } from "effect";
import { revalidatePath } from "next/cache";
import { runPromise } from "@/lib/server";
import {
	hasOrganizationSlot,
	ORGANIZATION_LIMIT_MESSAGE,
	ORGANIZATION_NAME_MAX_LENGTH,
	ORGANIZATION_NAME_TAKEN_MESSAGE,
	ORGANIZATION_RATE_MESSAGE,
	organizationCreationLimited,
	ownsOrganizationNamed,
	reserveOrganizationSlot,
} from "@/lib/workspace-creation-limits";

type CreateOrganizationResult =
	| { success: true; organizationId: Organisation.OrganisationId }
	| { success: false; error: string };

const refused = (error: string): CreateOrganizationResult => ({
	success: false,
	error,
});

async function removeOrganizationIcon(
	iconKey: ImageUpload.ImageUrlOrKey | undefined,
) {
	if (!iconKey) return;
	await Effect.gen(function* () {
		const [bucket] = yield* S3Buckets.getBucketAccess(Option.none());
		yield* bucket.deleteObject(iconKey);
	})
		.pipe(runPromise)
		.catch((error: unknown) => {
			console.error("Error removing refused organization icon:", error);
		});
}

// Thrown errors reach the browser as a redacted React error in production
// builds, so every refusal the person can act on is returned instead.
export async function createOrganization(
	formData: FormData,
): Promise<CreateOrganizationResult> {
	const user = await getCurrentUser();
	if (!user) return refused("Sign in again to create an organization.");

	const rawName = formData.get("name");
	const name = typeof rawName === "string" ? rawName.trim() : "";
	if (!name) return refused("Organization name is required");
	if (name.length > ORGANIZATION_NAME_MAX_LENGTH) {
		return refused(
			`Organization name must be ${ORGANIZATION_NAME_MAX_LENGTH} characters or fewer`,
		);
	}

	if (await organizationCreationLimited(user.id)) {
		return refused(ORGANIZATION_RATE_MESSAGE);
	}

	if (!(await hasOrganizationSlot(db(), user.id))) {
		return refused(ORGANIZATION_LIMIT_MESSAGE);
	}
	if (await ownsOrganizationNamed(db(), user.id, name)) {
		return refused(ORGANIZATION_NAME_TAKEN_MESSAGE);
	}

	const organizationId = Organisation.OrganisationId.make(nanoId());

	// Create the organization first
	const orgValues: {
		id: Organisation.OrganisationId;
		ownerId: User.UserId;
		name: string;
		iconUrl?: ImageUpload.ImageUrlOrKey;
	} = {
		id: organizationId,
		ownerId: user.id,
		name: name,
	};

	// Check if an icon file was uploaded
	const iconFile = formData.get("icon");
	if (iconFile && typeof iconFile !== "string") {
		// Validate file type
		if (!iconFile.type.startsWith("image/")) {
			return refused("File must be an image");
		}

		// Validate file size (limit to 2MB)
		if (iconFile.size > 2 * 1024 * 1024) {
			return refused("File size must be less than 2MB");
		}

		// Create a unique file key
		const fileExtension = iconFile.name.split(".").pop();
		const fileKey = ImageUpload.ImageKey.make(
			`organizations/${organizationId}/icon-${Date.now()}.${fileExtension}`,
		);

		try {
			await Effect.gen(function* () {
				const [bucket] = yield* S3Buckets.getBucketAccess(Option.none());

				yield* bucket.putObject(
					fileKey,
					yield* Effect.promise(() => iconFile.arrayBuffer()),
					{ contentType: iconFile.type },
				);
			}).pipe(runPromise);

			orgValues.iconUrl = fileKey;
		} catch (error) {
			console.error("Error uploading organization icon:", error);
			return refused("Could not upload the organization icon. Try again.");
		}
	}

	let outcome: "created" | "limit" | "duplicate";
	try {
		outcome = await db().transaction(async (tx) => {
			if (!(await reserveOrganizationSlot(tx, user.id))) return "limit";
			if (await ownsOrganizationNamed(tx, user.id, name)) return "duplicate";

			// Insert the organization with or without the icon URL
			await tx.insert(organizations).values(orgValues);

			// Add the user as an owner of the organization
			await tx.insert(organizationMembers).values({
				id: nanoId(),
				userId: user.id,
				role: "owner",
				organizationId,
			});

			// Set this as the active organization for the user
			await tx
				.update(users)
				.set({ activeOrganizationId: organizationId })
				.where(eq(users.id, user.id));
			return "created";
		});
	} catch (error) {
		await removeOrganizationIcon(orgValues.iconUrl);
		throw error;
	}
	if (outcome !== "created") {
		await removeOrganizationIcon(orgValues.iconUrl);
		return refused(
			outcome === "limit"
				? ORGANIZATION_LIMIT_MESSAGE
				: ORGANIZATION_NAME_TAKEN_MESSAGE,
		);
	}

	revalidatePath("/dashboard");
	return { success: true, organizationId };
}
