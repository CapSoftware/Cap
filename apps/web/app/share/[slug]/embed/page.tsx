import { followLoomLink } from "@/lib/loom-link";

export default async function LoomEmbedPage(
	props: PageProps<"/share/[slug]/embed">,
) {
	const { slug } = await props.params;
	const { t } = await props.searchParams;
	return followLoomLink({ slug, time: t, view: "embed" });
}
