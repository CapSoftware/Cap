import type { Metadata } from "next";
import {
	infraFaqs,
	infraSeo,
	infraSoftwareSchema,
} from "@/components/pages/infra/content";
import { InfraPage } from "@/components/pages/infra/InfraPage";
import { createBreadcrumbSchema, createFAQSchema } from "@/utils/web-schema";

const social = {
	title: infraSeo.title,
	description: infraSeo.ogDescription,
	images: [
		{ url: "/infra/og.png", width: 1200, height: 630, alt: infraSeo.title },
	],
};

export const metadata: Metadata = {
	title: infraSeo.title,
	description: infraSeo.description,
	openGraph: {
		...social,
		type: "website",
		url: infraSeo.path,
		siteName: "Cap",
	},
	twitter: { ...social, card: "summary_large_image" },
	alternates: {
		canonical: infraSeo.path,
		types: { "text/markdown": "/infra.md" },
	},
	keywords: [...infraSeo.keywords],
	robots: {
		index: true,
		follow: true,
		googleBot: {
			index: true,
			follow: true,
			"max-image-preview": "large",
			"max-snippet": -1,
		},
	},
};

const schemas = [
	createBreadcrumbSchema([
		{ name: "Home", url: "https://cap.so" },
		{ name: "Cap Infra", url: infraSeo.url },
	]),
	createFAQSchema(
		infraFaqs.map((faq) => ({ question: faq.question, answer: faq.answer })),
	),
	infraSoftwareSchema,
];

export default function Page() {
	return (
		<>
			{schemas.map((schema) => (
				<script key={schema["@type"]} type="application/ld+json">
					{JSON.stringify(schema).replace(/</g, "\\u003c")}
				</script>
			))}
			<InfraPage />
		</>
	);
}
