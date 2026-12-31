const LONGEST_WAIT_MS = 60_000;

const loading = new Map<() => Promise<unknown>, Promise<unknown>>();

async function retry(load: () => Promise<unknown>) {
	for (let wait = 5_000; ; wait = Math.min(wait * 2, LONGEST_WAIT_MS)) {
		try {
			return await load();
		} catch {
			await new Promise((resolve) => setTimeout(resolve, wait));
		}
	}
}

// Keyed by the function, so a module-level loader has one retry loop for the
// whole tab however often its component mounts.
export function untilLoaded<Module>(
	load: () => Promise<Module>,
): Promise<Module> {
	const loaded = loading.get(load) ?? retry(load);
	loading.set(load, loaded);
	return loaded as Promise<Module>;
}
