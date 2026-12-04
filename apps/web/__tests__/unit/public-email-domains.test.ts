import { describe, expect, it } from "vitest";
import {
	sharesInviterCompanyDomain,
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

describe("workEmailDomain", () => {
	it("returns the normalized company domain", () => {
		expect(workEmailDomain(" Alex@Acme.Dev ")).toBe("acme.dev");
		expect(workEmailDomain("sam@eu.acme.dev")).toBe("eu.acme.dev");
		expect(workEmailDomain("sam@studio.ac")).toBe("studio.ac");
	});

	it("skips personal and relay providers", () => {
		expect(workEmailDomain("sam@gmail.com")).toBeNull();
		expect(workEmailDomain("sam@icloud.com")).toBeNull();
		expect(workEmailDomain("sam@passmail.net")).toBeNull();
		expect(workEmailDomain("sam@simplelogin.com")).toBeNull();
		expect(workEmailDomain("sam@mozmail.com")).toBeNull();
	});

	it("skips schools and governments", () => {
		expect(workEmailDomain("sam@harvard.edu")).toBeNull();
		expect(workEmailDomain("sam@cs.ox.ac.uk")).toBeNull();
		expect(workEmailDomain("sam@agency.gov")).toBeNull();
		expect(workEmailDomain("sam@service.gov.uk")).toBeNull();
		expect(workEmailDomain("sam@ville.gouv.fr")).toBeNull();
	});

	it("skips addresses without a usable domain", () => {
		expect(workEmailDomain("sam@")).toBeNull();
		expect(workEmailDomain("sam@localhost")).toBeNull();
		expect(workEmailDomain("acme.dev")).toBeNull();
	});
});
