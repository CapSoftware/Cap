import "server-only";

import { rankDocsForQuery, tokenizeQuery } from "@/lib/docs-ask";
import { type ChangelogEntry, getChangelogEntries } from "@/utils/changelog";
import { type Doc, getAllDocs } from "@/utils/docs";

const LATEST_RELEASE_COUNT = 3;
const LATEST_RELEASE_INTRO_CHARS = 700;
const LATEST_RELEASE_HIGHLIGHTS = 14;
const RANKED_DOC_LIMIT = 2;
const RANKED_DOC_CHARS = 2500;
const RANKED_NOTE_LIMIT = 8;
const RANKED_NOTE_CHARS = 450;
const KNOWLEDGE_TOTAL_CHARS = 11000;

export type MessengerKnowledgeSources = {
	docs: Doc[];
	changelog: ChangelogEntry[];
};

type ReleaseNote = {
	entry: ChangelogEntry;
	text: string;
	searchText: string;
};

let cachedSources: MessengerKnowledgeSources | null = null;

const loadOrEmpty = <T>(load: () => T[]): T[] => {
	try {
		return load();
	} catch {
		return [];
	}
};

// Docs and release notes ship with each deployment, so one read per server
// instance is enough. A read failure leaves the chat on its reference guide.
export const getMessengerKnowledgeSources = (): MessengerKnowledgeSources => {
	if (cachedSources) return cachedSources;
	cachedSources = {
		docs: loadOrEmpty(getAllDocs),
		changelog: loadOrEmpty(getChangelogEntries),
	};
	return cachedSources;
};

const releaseLabel = (entry: ChangelogEntry) => {
	const app =
		entry.platform === "desktop"
			? "Cap Desktop"
			: entry.platform === "web"
				? "Cap web app"
				: entry.platform === "mobile"
					? "Cap mobile"
					: "Cap extension";
	const version = entry.metadata.version ? ` ${entry.metadata.version}` : "";
	const date = entry.metadata.publishedAt
		? `, released ${entry.metadata.publishedAt}`
		: "";
	return `${app}${version}${date}`;
};

const releaseNotes = (entry: ChangelogEntry): ReleaseNote[] =>
	entry.details
		.split("\n")
		.map((line) => line.trim())
		.filter((line) => /^[-*] /.test(line))
		.map((line) => line.replace(/^[-*] /, ""))
		.map((text) => ({ entry, text, searchText: text.toLowerCase() }));

const highlightTitle = (note: string) => /^\*\*(.+?)\*\*/.exec(note)?.[1];

const isDesktopRelease = (entry: ChangelogEntry) =>
	entry.platform === "desktop" && Boolean(entry.metadata.version);

const buildLatestReleasesSection = (changelog: ChangelogEntry[]) => {
	const latest = changelog
		.filter(isDesktopRelease)
		.slice(0, LATEST_RELEASE_COUNT);
	if (latest.length === 0) return "";

	const blocks = latest.map((entry) => {
		const highlights = releaseNotes(entry)
			.map((note) => highlightTitle(note.text))
			.filter((title): title is string => Boolean(title))
			.slice(0, LATEST_RELEASE_HIGHLIGHTS);
		const intro = entry.intro.slice(0, LATEST_RELEASE_INTRO_CHARS);
		return [
			`${releaseLabel(entry)}: ${entry.metadata.title}`,
			intro,
			highlights.length > 0 ? `Highlights: ${highlights.join(", ")}.` : "",
		]
			.filter((part) => part.length > 0)
			.join("\n");
	});

	return `LATEST DESKTOP RELEASES (newest first, full notes at https://cap.so/changelog):\n${blocks.join("\n\n")}`;
};

const scoreNote = (note: ReleaseNote, terms: string[]) => {
	let score = 0;
	for (const term of terms) {
		if (note.searchText.includes(term)) score += 1;
	}
	return score;
};

const buildRankedNotesSection = (
	terms: string[],
	changelog: ChangelogEntry[],
) => {
	if (terms.length === 0) return "";
	// Newest entries come first and the sort is stable, so ties favour the
	// latest release.
	const ranked = changelog
		.flatMap(releaseNotes)
		.map((note) => ({ note, score: scoreNote(note, terms) }))
		.filter((item) => item.score > 0)
		.sort((a, b) => b.score - a.score)
		.slice(0, RANKED_NOTE_LIMIT);
	if (ranked.length === 0) return "";

	const lines = ranked.map(
		({ note }) =>
			`- (${releaseLabel(note.entry)}) ${note.text.slice(0, RANKED_NOTE_CHARS)}`,
	);
	return `RELEASE NOTES MATCHING THIS QUESTION:\n${lines.join("\n")}`;
};

const buildRankedDocsSection = (query: string, docs: Doc[]) => {
	const ranked = rankDocsForQuery(query, docs).slice(0, RANKED_DOC_LIMIT);
	if (ranked.length === 0) return "";

	const blocks = ranked.map(
		(doc) =>
			`${doc.metadata.title} (https://cap.so/docs/${doc.slug}):\n${doc.content.slice(0, RANKED_DOC_CHARS)}`,
	);
	return `DOCS PAGES MATCHING THIS QUESTION:\n${blocks.join("\n\n")}`;
};

export const buildMessengerKnowledge = (
	query: string,
	sources: MessengerKnowledgeSources,
) => {
	const terms = tokenizeQuery(query);
	const sections = [
		buildLatestReleasesSection(sources.changelog),
		buildRankedNotesSection(terms, sources.changelog),
		buildRankedDocsSection(query, sources.docs),
	].filter((section) => section.length > 0);

	const kept: string[] = [];
	let total = 0;
	for (const section of sections) {
		if (total + section.length > KNOWLEDGE_TOTAL_CHARS) {
			const room = KNOWLEDGE_TOTAL_CHARS - total;
			if (room > 200) kept.push(section.slice(0, room));
			break;
		}
		kept.push(section);
		total += section.length + 2;
	}
	return kept.join("\n\n");
};
