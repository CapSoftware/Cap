/** Retries a code download that failed, further and further apart. */
export async function untilLoaded<Module>(
	load: () => Promise<Module>,
): Promise<Module> {
	for (let wait = 5_000; ; wait *= 2) {
		try {
			return await load();
		} catch {
			await new Promise((resolve) => setTimeout(resolve, wait));
		}
	}
}
