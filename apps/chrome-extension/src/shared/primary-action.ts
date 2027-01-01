export function isPlainKeyPress(event: KeyboardEvent) {
	return !(
		event.repeat ||
		event.isComposing ||
		event.ctrlKey ||
		event.altKey ||
		event.metaKey ||
		event.shiftKey
	);
}

export function enablePrimaryAction() {
	document.addEventListener("keydown", (event) => {
		if (
			event.key !== "Enter" ||
			event.defaultPrevented ||
			!isPlainKeyPress(event) ||
			event.target !== document.body ||
			document.querySelector("dialog[open], [role=listbox]")
		)
			return;
		const primary = document.querySelector<HTMLButtonElement>(
			'button[aria-keyshortcuts="Enter"]:enabled',
		);
		if (!primary || primary.closest("[hidden], [inert]")) return;
		event.preventDefault();
		primary.click();
	});
}
