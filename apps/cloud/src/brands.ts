import fork from "../../../crates/fork-brand/brand.json";

// A shared page wears the brand of the product that shared it: this app's own
// shares wear its own brand (brand.json), a space a product publishes with the
// publish key wears that product's (PUBLISH_BRAND). The name, icon and home link in the page's
// header, its tab icon and its preview card all come from here.
export interface Brand {
	id: string;
	name: string;
	// Square icon served from public/, shown in the header and the tab.
	icon: string;
	iconType: string;
	home: string;
	// Shown when a preview card cannot be drawn (a title the card font lacks).
	card: string;
	// The product's colour as #rrggbb: the preview card's bottom band and the viewer's top bar.
	color: string;
}

export const BRANDS: Record<string, Brand> = {
	[fork.slug]: {
		id: fork.slug,
		name: fork.display_name,
		icon: "/icon.png",
		iconType: "image/png",
		home: "/",
		card: "/card.png",
		color: "#245de8",
	},
	jacks: {
		id: "jacks",
		name: "jacks",
		icon: "/brands/jacks/icon.svg",
		iconType: "image/svg+xml",
		home: "https://jacks.med",
		card: "/brands/jacks/card.png",
		color: "#2f6bb0",
	},
	sengi: {
		id: "sengi",
		name: "Sengi",
		icon: "/brands/sengi/icon.png",
		iconType: "image/png",
		home: "https://sengi.run",
		card: "/brands/sengi/card.png",
		color: "#075ee5",
	},
	mezze: {
		id: "mezze",
		name: "Mezze",
		icon: "/brands/mezze/icon.png",
		iconType: "image/png",
		home: "https://mezze.sh",
		card: "/brands/mezze/card.png",
		color: "#5e7a2c",
	},
	potluck: {
		id: "potluck",
		name: "Potluck",
		icon: "/brands/potluck/icon.png",
		iconType: "image/png",
		home: "https://potluck.sh",
		card: "/brands/potluck/card.png",
		color: "#c8402f",
	},
};

export const DEFAULT_BRAND = BRANDS[fork.slug];

export const knownBrand = (id: unknown): id is string =>
	typeof id === "string" && Object.hasOwn(BRANDS, id);

export const brandOf = (id: string | undefined): Brand =>
	id && knownBrand(id) ? BRANDS[id] : DEFAULT_BRAND;

// Fills the brand placeholders public/*.html carry.
export const fillBrand = (html: string, brand: Brand, origin: string) =>
	html
		.replaceAll("%app%", brand.name)
		.replaceAll("%brand_id%", brand.id)
		.replaceAll("%accent%", brand.color)
		.replaceAll("%card%", brand.card)
		.replaceAll("%icon_type%", brand.iconType)
		.replaceAll("%icon%", brand.icon)
		.replaceAll("%home%", brand.home)
		.replaceAll("%repo%", fork.repo_url)
		.replaceAll("%origin%", origin);
