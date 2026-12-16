import { PRICING } from "@/data/pricing";

export const LOOM_BUSINESS = {
	/** Per user, billed monthly. */
	monthly: 18,
	/** Per user, charged once a year. */
	yearlyTotal: 180,
} as const;

export const CAP_PRO = PRICING.pro;

export const SIGNUP_PATH = "/signup";

export const TRUST_PORTAL_URL = "https://trust.cap.so";

export const proofItems = [
	"SOC 2 Type II",
	"ISO 27001",
	"HIPAA, BAA available",
	"Open source, 26k+ GitHub stars",
	"100,000+ users",
	"Mac, Windows and Linux",
] as const;

export type Faq = { question: string; answer: string };

const freePlanFaq: Faq = {
	question: "Is there a free plan?",
	answer:
		"Yes. The free plan includes 25 shareable links a month, each up to 5 minutes, for personal use. Teams use Cap Pro.",
};

const storageFaq: Faq = {
	question: "Can we keep recordings in our own storage?",
	answer:
		"Yes. Connect your own S3 bucket, or self-host the whole platform. Cap is open source, so your team can read every line.",
};

const baaFaq: Faq = {
	question: "Is there a BAA for HIPAA?",
	answer:
		"Yes. Cap is SOC 2 Type II and ISO 27001 audited, and a BAA is available for HIPAA. Email hello@cap.so to ask for one.",
};

const seatFaq: Faq = {
	question: "Who needs a paid seat?",
	answer:
		"People who record and share on Cap Pro need a seat. Teammates who only watch join for free, and anyone you share a link with can watch in the browser without an account.",
};

export const loomFaqs: Faq[] = [
	freePlanFaq,
	{
		question: "Do our Loom links stop working?",
		answer:
			"No. Your Loom links keep working until you cancel Loom, so nothing breaks while you switch.",
	},
	{
		question: "Is Loom import included?",
		answer:
			"Loom import is part of Cap Pro. Paste one link, or upload a CSV of up to 500 links mapped to teammates and spaces.",
	},
	seatFaq,
	storageFaq,
	baaFaq,
];

export const teamsFaqs: Faq[] = [
	freePlanFaq,
	seatFaq,
	storageFaq,
	baaFaq,
	{
		question: "Does Cap work on every computer on our team?",
		answer:
			"Yes. Cap runs on Mac, Windows and Linux, and viewers watch in any browser.",
	},
];

// Paid landing pages: kept out of search results and the sitemap.
export const LANDING_ROBOTS = {
	index: false,
	follow: false,
	googleBot: { index: false, follow: false },
};
