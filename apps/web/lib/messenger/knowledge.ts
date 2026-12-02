import "server-only";

import { tokenizeQuery } from "@/lib/docs-ask";
import { type ChangelogEntry, getChangelogEntries } from "@/utils/changelog";
import { type Doc, getAllDocs } from "@/utils/docs";

const LATEST_RELEASE_COUNT = 3;
const LATEST_RELEASE_INTRO_CHARS = 600;
const LATEST_RELEASE_HIGHLIGHTS = 14;
const LATEST_RELEASES_SECTION_CHARS = 3500;
const RANKED_DOC_LIMIT = 2;
const RANKED_DOC_CHARS = 2500;
const RANKED_DOCS_SECTION_CHARS = 5400;
const RANKED_NOTE_LIMIT = 8;
const RANKED_NOTE_CHARS = 400;
const RANKED_NOTES_SECTION_CHARS = 3600;
const TERM_OCCURRENCE_CAP = 12;

// Chat questions carry more filler than docs searches ("does it work",
// "I need help"). These words match most pages and drown out the real topic.
const CHAT_STOP_WORDS = new Set([
	"able",
	"also",
	"any",
	"anyone",
	"get",
	"got",
	"have",
	"hello",
	"help",
	"hey",
	"just",
	"know",
	"like",
	"make",
	"need",
	"not",
	"please",
	"really",
	"should",
	"some",
	"still",
	"thanks",
	"that",
	"there",
	"this",
	"try",
	"trying",
	"want",
	"way",
	"when",
	"where",
	"which",
	"who",
	"will",
	"work",
	"working",
	"works",
	"would",
]);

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

export const tokenizeChatQuery = (query: string) =>
	tokenizeQuery(query).filter((term) => !CHAT_STOP_WORDS.has(term));

const countOccurrences = (haystack: string, needle: string) => {
	let count = 0;
	let index = haystack.indexOf(needle);
	while (index !== -1 && count < TERM_OCCURRENCE_CAP) {
		count++;
		index = haystack.indexOf(needle, index + needle.length);
	}
	return count;
};

// Terms that appear in fewer documents say more about what the user wants.
const inverseFrequency = (terms: string[], texts: string[]) =>
	new Map(
		terms.map((term) => {
			const matches = texts.filter((text) => text.includes(term)).length;
			return [term, Math.log(1 + texts.length / (1 + matches))];
		}),
	);

const rankByScore = <T>(items: T[], score: (item: T) => number) =>
	items
		.map((item) => ({ item, score: score(item) }))
		.filter((entry) => entry.score > 0)
		.sort((a, b) => b.score - a.score)
		.map((entry) => entry.item);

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

	return `LATEST DESKTOP RELEASES (newest first, full notes at https://cap.so/changelog):\n${blocks.join("\n\n")}`.slice(
		0,
		LATEST_RELEASES_SECTION_CHARS,
	);
};

const buildRankedDocsSection = (terms: string[], docs: Doc[]) => {
	if (terms.length === 0 || docs.length === 0) return "";
	const indexed = docs.map((doc) => ({
		doc,
		title: doc.metadata.title.toLowerCase(),
		slug: doc.slug.toLowerCase(),
		summary: (doc.metadata.summary ?? "").toLowerCase(),
		content: doc.content.toLowerCase(),
	}));
	const weights = inverseFrequency(
		terms,
		indexed.map(
			(item) => `${item.title} ${item.slug} ${item.summary} ${item.content}`,
		),
	);
	const ranked = rankByScore(indexed, (item) => {
		let score = 0;
		for (const term of terms) {
			let termScore = countOccurrences(item.content, term);
			if (item.title.includes(term)) termScore += 8;
			if (item.slug.includes(term)) termScore += 6;
			if (item.summary.includes(term)) termScore += 4;
			score += termScore * (weights.get(term) ?? 0);
		}
		return score;
	}).slice(0, RANKED_DOC_LIMIT);
	if (ranked.length === 0) return "";

	const blocks = ranked.map(
		({ doc }) =>
			`${doc.metadata.title} (https://cap.so/docs/${doc.slug}):\n${doc.content.slice(0, RANKED_DOC_CHARS)}`,
	);
	return `DOCS PAGES MATCHING THIS QUESTION:\n${blocks.join("\n\n")}`.slice(
		0,
		RANKED_DOCS_SECTION_CHARS,
	);
};

const buildRankedNotesSection = (
	terms: string[],
	changelog: ChangelogEntry[],
) => {
	if (terms.length === 0) return "";
	const notes = changelog.flatMap(releaseNotes);
	const weights = inverseFrequency(
		terms,
		notes.map((note) => note.searchText),
	);
	// Newest entries come first and the sort is stable, so ties favour the
	// latest release.
	const ranked = rankByScore(notes, (note) => {
		let score = 0;
		for (const term of terms) {
			if (note.searchText.includes(term)) score += weights.get(term) ?? 0;
		}
		return score;
	}).slice(0, RANKED_NOTE_LIMIT);
	if (ranked.length === 0) return "";

	const lines = ranked.map(
		(note) =>
			`- (${releaseLabel(note.entry)}) ${note.text.slice(0, RANKED_NOTE_CHARS)}`,
	);
	return `RELEASE NOTES MATCHING THIS QUESTION:\n${lines.join("\n")}`.slice(
		0,
		RANKED_NOTES_SECTION_CHARS,
	);
};

export const MESSENGER_KNOWLEDGE_MAX_CHARS =
	LATEST_RELEASES_SECTION_CHARS +
	RANKED_DOCS_SECTION_CHARS +
	RANKED_NOTES_SECTION_CHARS +
	4;

export const buildMessengerKnowledge = (
	query: string,
	sources: MessengerKnowledgeSources,
) => {
	const terms = tokenizeChatQuery(query);
	return [
		buildLatestReleasesSection(sources.changelog),
		buildRankedDocsSection(terms, sources.docs),
		buildRankedNotesSection(terms, sources.changelog),
	]
		.filter((section) => section.length > 0)
		.join("\n\n");
};
