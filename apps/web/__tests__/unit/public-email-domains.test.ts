import * as shared from "@cap/database/public-email-domains";
import { describe, expect, it } from "vitest";
import * as web from "@/lib/public-email-domains";
import {
	isWorkEmail,
	sharesInviterCompanyDomain,
	storedEmailDomain,
	workEmailDomain,
} from "@/lib/public-email-domains";

describe("sharesInviterCompanyDomain", () => {
	it("matches addresses on the inviter's own company domain", () => {
		expect(
			sharesInviterCompanyDomain("Admin@Acme.dev", " teammate@acme.dev "),
		).toBe(true);
	});

	it("does not match other domains or subdomains", () => {
		expect(
			sharesInviterCompanyDomain("admin@acme.dev", "someone@elsewhere.dev"),
		).toBe(false);
		expect(
			sharesInviterCompanyDomain("admin@acme.dev", "someone@eu.acme.dev"),
		).toBe(false);
	});

	it("does not treat public email providers as a shared company", () => {
		expect(
			sharesInviterCompanyDomain("admin@gmail.com", "someone@gmail.com"),
		).toBe(false);
		expect(
			sharesInviterCompanyDomain("admin@outlook.com", "someone@outlook.com"),
		).toBe(false);
	});

	it("does not match without a usable inviter address", () => {
		expect(sharesInviterCompanyDomain(null, "someone@acme.dev")).toBe(false);
		expect(sharesInviterCompanyDomain("admin@", "someone@acme.dev")).toBe(
			false,
		);
		expect(sharesInviterCompanyDomain("admin@acme.dev", "acme.dev")).toBe(
			false,
		);
	});
});

describe("storedEmailDomain", () => {
	it("takes everything after the last @, trims spaces and lowercases", () => {
		expect(storedEmailDomain("Alex@Acme.Dev")).toBe("acme.dev");
		expect(storedEmailDomain(" sam@acme.dev ")).toBe("acme.dev");
		expect(storedEmailDomain("a@b@Acme.dev")).toBe("acme.dev");
		expect(storedEmailDomain("no-at-sign")).toBe("no-at-sign");
	});
});

describe("workEmailDomain", () => {
	it("keeps company domains exactly", () => {
		expect(workEmailDomain("acme.dev")).toBe("acme.dev");
		expect(workEmailDomain("eu.acme.dev")).toBe("eu.acme.dev");
		expect(workEmailDomain("studio.ac")).toBe("studio.ac");
	});

	it("skips personal and relay providers", () => {
		for (const domain of [
			"gmail.com",
			"icloud.com",
			"passmail.net",
			"passmail.com",
			"passinbox.com",
			"simplelogin.com",
			"aleeas.com",
			"mozmail.com",
		]) {
			expect(workEmailDomain(domain)).toBeNull();
		}
	});

	it("skips schools and governments", () => {
		for (const domain of [
			"harvard.edu",
			"cs.ox.ac.uk",
			"agency.gov",
			"service.gov.uk",
			"ville.gouv.fr",
		]) {
			expect(workEmailDomain(domain)).toBeNull();
		}
	});

	it("skips values that are not a usable domain", () => {
		expect(workEmailDomain("")).toBeNull();
		expect(workEmailDomain("localhost")).toBeNull();
		expect(workEmailDomain("acme.dev ")).toBeNull();
	});
});

describe("shared email domain rules", () => {
	it("re-exports the package module so web and Loops agree", () => {
		expect(web.isPublicEmailDomain).toBe(shared.isPublicEmailDomain);
		expect(web.isWorkEmail).toBe(shared.isWorkEmail);
		expect(web.workEmailDomain).toBe(shared.workEmailDomain);
	});

	it("treats relay and regional providers as personal everywhere", () => {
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
		]) {
			expect(isWorkEmail(`someone@${domain}`), domain).toBe(false);
			expect(workEmailDomain(domain), domain).toBeNull();
			expect(
				sharesInviterCompanyDomain(`a@${domain}`, `b@${domain}`),
				domain,
			).toBe(false);
		}
	});
});
