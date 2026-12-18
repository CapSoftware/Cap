const MONTH_DAY = new Intl.DateTimeFormat("en-US", {
	month: "short",
	day: "numeric",
});

// A meta-line relative time that always fits: "just now", "12m ago",
// "3h ago", "2d ago", then "Dec 5".
export function formatShortAgo(date: Date, now: number = Date.now()) {
	const time = date.getTime();
	if (Number.isNaN(time)) return "";
	const minutes = Math.max(0, Math.round((now - time) / 60_000));
	if (minutes < 1) return "just now";
	if (minutes < 60) return `${minutes}m ago`;
	const hours = Math.round(minutes / 60);
	if (hours < 24) return `${hours}h ago`;
	const days = Math.round(hours / 24);
	if (days < 30) return `${days}d ago`;
	return MONTH_DAY.format(date);
}
