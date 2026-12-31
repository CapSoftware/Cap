import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	user: null as null | { id: string; email: string },
	target: null as null | {
		organizationId: string;
		organizationName: string;
	},
	sendOrganizationInvites: vi.fn(),
	updateOrganizationDetails: vi.fn(),
	trackServerEvent: vi.fn(),
	updateSet: vi.fn(),
}));

vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => mocks.user,
}));
vi.mock("@/lib/team-path", () => ({
	findTeamPathTarget: async () => mocks.target,
}));
vi.mock("@/actions/organization/send-invites", () => ({
	sendOrganizationInvites: mocks.sendOrganizationInvites,
}));
vi.mock("@/actions/organization/update-details", () => ({
	updateOrganizationDetails: mocks.updateOrganizationDetails,
}));
vi.mock("@/lib/server-analytics", () => ({
	trackServerEvent: mocks.trackServerEvent,
}));
vi.mock("@cap/database", () => ({
	db: () => ({
		update: () => ({
			set: (values: unknown) => {
				mocks.updateSet(values);
				return { where: async () => undefined };
			},
		}),
	}),
}));

const { dismissTeamPathCard, startTeamWorkspace } = await import(
	"@/actions/organization/team-path"
);

const inviteResult = (overrides: Record<string, string[]> = {}) => ({
	success: true,
	failedEmails: [],
	skippedEmails: [],
	pendingEmails: [],
	addedEmails: [],
	sentEmails: [],
	...overrides,
});

describe("team workspace card actions", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		mocks.user = { id: "user-1", email: "Alex@Acme.dev" };
		mocks.target = {
			organizationId: "org-own",
			organizationName: "My Organization",
		};
		mocks.sendOrganizationInvites.mockResolvedValue(inviteResult());
	});

	it("requires a signed-in user", async () => {
		mocks.user = null;
		await expect(
			startTeamWorkspace({ workspaceName: "Acme", emails: ["a@acme.dev"] }),
		).rejects.toThrow("Unauthorized");
		await expect(dismissTeamPathCard()).rejects.toThrow("Unauthorized");
	});

	it("rejects missing names and unusable email lists without inviting", async () => {
		for (const input of [
			{ workspaceName: " ", emails: ["a@acme.dev"] },
			{ workspaceName: "x".repeat(101), emails: ["a@acme.dev"] },
			{ workspaceName: "Acme", emails: [] },
			{ workspaceName: "Acme", emails: ["not-an-email", "alex@acme.dev"] },
			{ workspaceName: "Acme", emails: "a@acme.dev" },
			{
				workspaceName: "Acme",
				emails: Array.from({ length: 21 }, (_, i) => `p${i}@acme.dev`),
			},
		]) {
			expect(await startTeamWorkspace(input)).toEqual({
				ok: false,
				reason: "invalid",
			});
		}
		expect(mocks.sendOrganizationInvites).not.toHaveBeenCalled();
		expect(mocks.updateOrganizationDetails).not.toHaveBeenCalled();
	});

	it("rechecks eligibility on the server before changing anything", async () => {
		mocks.target = null;
		expect(
			await startTeamWorkspace({
				workspaceName: "Acme",
				emails: ["sam@acme.dev"],
			}),
		).toEqual({ ok: false, reason: "unavailable" });
		expect(mocks.updateOrganizationDetails).not.toHaveBeenCalled();
		expect(mocks.sendOrganizationInvites).not.toHaveBeenCalled();
	});

	it("names the viewer's own workspace and invites through the organization flow", async () => {
		mocks.sendOrganizationInvites.mockResolvedValue(
			inviteResult({
				failedEmails: ["kim@acme.dev"],
				skippedEmails: ["lee@acme.dev"],
			}),
		);
		const result = await startTeamWorkspace({
			workspaceName: "  Acme  ",
			emails: [
				" Sam@Acme.dev ",
				"sam@acme.dev",
				"kim@acme.dev",
				"lee@acme.dev",
				"alex@acme.dev",
			],
		});

		expect(mocks.updateOrganizationDetails).toHaveBeenCalledWith({
			organizationName: "Acme",
			organizationId: "org-own",
		});
		expect(mocks.sendOrganizationInvites).toHaveBeenCalledWith(
			["sam@acme.dev", "kim@acme.dev", "lee@acme.dev"],
			"org-own",
			"member",
			{ sendEmailNotifications: true },
		);
		expect(result).toEqual({
			ok: true,
			invited: ["sam@acme.dev", "lee@acme.dev"],
			failed: ["kim@acme.dev"],
			notEmailed: ["lee@acme.dev"],
		});
		expect(mocks.trackServerEvent).toHaveBeenCalledWith(
			"user-1",
			"team_path_invites_sent",
			{ invites: 2, failed: 1, renamed: true },
		);
	});

	it("reports a failure when no invite went out", async () => {
		mocks.sendOrganizationInvites.mockResolvedValue(
			inviteResult({ failedEmails: ["sam@acme.dev"] }),
		);
		expect(
			await startTeamWorkspace({
				workspaceName: "Acme",
				emails: ["sam@acme.dev"],
			}),
		).toEqual({
			ok: false,
			reason: "error",
			message: "Invites couldn't be sent to sam@acme.dev. Try again.",
		});
		expect(mocks.trackServerEvent).not.toHaveBeenCalled();
	});

	it("keeps the current name when it is unchanged", async () => {
		mocks.target = { organizationId: "org-own", organizationName: "Acme" };
		await startTeamWorkspace({ workspaceName: "Acme", emails: ["s@acme.dev"] });
		expect(mocks.updateOrganizationDetails).not.toHaveBeenCalled();
	});

	it("passes the invite rate limit message through", async () => {
		mocks.sendOrganizationInvites.mockRejectedValue(
			new Error("Too many invites sent. Please try again later."),
		);
		expect(
			await startTeamWorkspace({
				workspaceName: "Acme",
				emails: ["s@acme.dev"],
			}),
		).toEqual({
			ok: false,
			reason: "error",
			message: "Too many invites sent. Please try again later.",
		});
	});

	it("stores the dismissal on the user and tracks it", async () => {
		await dismissTeamPathCard();
		expect(mocks.updateSet).toHaveBeenCalledTimes(1);
		expect(mocks.trackServerEvent).toHaveBeenCalledWith(
			"user-1",
			"team_path_dismissed",
		);
	});
});
