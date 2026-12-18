"use client";

import { buildEnv } from "@cap/env";
import type { Video } from "@cap/web-domain";
import { useMutation } from "@tanstack/react-query";
import { useRouter } from "next/navigation";
import { useId, useState } from "react";
import { verifyVideoPassword } from "@/actions/videos/password";
import { PasswordDoodle } from "@/components/paper-state/doodles";
import {
	PaperState,
	paperStateStyles as styles,
} from "@/components/paper-state/PaperState";
import { TOO_MANY_PASSWORD_ATTEMPTS } from "@/lib/password-attempts";

export function PasswordGate({ videoId }: { videoId: Video.VideoId }) {
	const [password, setPassword] = useState("");
	const router = useRouter();

	const verifyPassword = useMutation({
		mutationFn: () =>
			verifyVideoPassword(videoId, password).then((v) => {
				if (v.success) return v.value;
				throw new Error(v.error);
			}),
		onSuccess: () => router.refresh(),
	});

	const failed = verifyPassword.isError;
	const errorId = useId();
	const busy = verifyPassword.isPending || verifyPassword.isSuccess;

	return (
		<PaperState
			homeHref={buildEnv.NEXT_PUBLIC_WEB_URL}
			doodle={<PasswordDoodle />}
			title="This Cap is password protected"
			lede="Enter the password the owner gave you."
		>
			<form
				className={styles.form}
				onSubmit={(event) => {
					event.preventDefault();
					if (!busy && password.trim()) verifyPassword.mutate();
				}}
			>
				<input
					className={styles.input}
					type="password"
					aria-label="Password"
					placeholder="Password"
					autoComplete="current-password"
					value={password}
					aria-invalid={failed}
					aria-describedby={failed ? errorId : undefined}
					onChange={(event) => {
						setPassword(event.target.value);
						if (failed) verifyPassword.reset();
					}}
					// biome-ignore lint/a11y/noAutofocus: the password is the only thing to do on this page
					autoFocus
				/>
				<button
					type="submit"
					className={styles.cta}
					disabled={busy || !password.trim()}
				>
					{busy ? "Checking…" : "Unlock"}
				</button>
				{/* Always in the layout, so the message appearing doesn't move the
				    page, and already in the tree, so it is announced. */}
				<p id={errorId} className={`${styles.error} min-h-5`} role="alert">
					{failed
						? verifyPassword.error.message === TOO_MANY_PASSWORD_ATTEMPTS
							? TOO_MANY_PASSWORD_ATTEMPTS
							: "That password didn't work. Check it and try again."
						: null}
				</p>
			</form>
		</PaperState>
	);
}
