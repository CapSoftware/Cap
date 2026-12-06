import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	env: { CAP_TEAM_PATH_EXCLUDED_DOMAINS: undefined as string | undefined },
	disposable: vi.fn(async (_domain: string) => false),
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/env", () => ({ serverEnv: () => mocks.env }));
vi.mock("@cap/database/auth/disposable-email", () => ({
	isDisposableEmailDomain: mocks.disposable,
}));

const { isTeamWorkDomain } = await import("@/lib/team-domain");
const { isPublicEmailDomain } = await import(
	"@cap/database/public-email-domains"
);

describe("isTeamWorkDomain", () => {
	beforeEach(() => {
		mocks.env.CAP_TEAM_PATH_EXCLUDED_DOMAINS = undefined;
		mocks.disposable.mockReset();
		mocks.disposable.mockResolvedValue(false);
	});

	it("accepts a company domain", async () => {
		expect(await isTeamWorkDomain("acme-co.example")).toBe(true);
		expect(mocks.disposable).toHaveBeenCalledWith("acme-co.example");
	});

	it("rejects personal, relay and throwaway providers seen in real sign-ups", async () => {
		for (const domain of [
			"passmail.net",
			"passmail.com",
			"passinbox.com",
			"simplelogin.com",
			"aleeas.com",
			"mozmail.com",
			"yopmail.com",
			"mailshan.com",
			"foxmail.com",
			"gmail.com",
			"seznam.cz",
			"139.com",
			"bk.ru",
			"tuta.io",
		]) {
			expect(await isTeamWorkDomain(domain), domain).toBe(false);
		}
	});

	it("uses the vendored provider dataset, including country variants", async () => {
		for (const domain of ["yahoo.co.id", "orange.fr", "comcast.net"]) {
			expect(isPublicEmailDomain(domain), domain).toBe(true);
			expect(await isTeamWorkDomain(domain), domain).toBe(false);
		}
	});

	it("matches the exact domain only", async () => {
		expect(await isTeamWorkDomain("mail.gmail-partner.example")).toBe(true);
		expect(isPublicEmailDomain("eu.gmail.com")).toBe(false);
	});

	it("rejects schools, governments and configured exclusions", async () => {
		mocks.env.CAP_TEAM_PATH_EXCLUDED_DOMAINS =
			" Internal.Example , other.example";
		for (const domain of [
			"uni.edu",
			"lab.ac.uk",
			"city.gov",
			"internal.example",
		]) {
			expect(await isTeamWorkDomain(domain), domain).toBe(false);
		}
		expect(await isTeamWorkDomain("acme-co.example")).toBe(true);
	});

	it("rejects disposable domains and checks internationalised names in ASCII form", async () => {
		mocks.disposable.mockImplementation(
			async (domain) => domain === "xn--bcher-kva.example",
		);
		expect(await isTeamWorkDomain("bücher.example")).toBe(false);
		expect(mocks.disposable).toHaveBeenCalledWith("xn--bcher-kva.example");
	});

	it("rejects empty and malformed values", async () => {
		for (const domain of [null, undefined, "", "localhost", "acme .example"]) {
			expect(await isTeamWorkDomain(domain)).toBe(false);
		}
		expect(mocks.disposable).not.toHaveBeenCalled();
	});
});
