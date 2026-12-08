import { followLoomLink } from "@/lib/loom-link";

export default async function LoomSharePage(props: PageProps<"/share/[slug]">) {
	const { slug } = await props.params;
	const { t } = await props.searchParams;
	return followLoomLink({ slug, time: t, view: "s" });
}
