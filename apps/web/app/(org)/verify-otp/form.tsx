"use client";

import { Button, LogoBadge } from "@cap/ui";
import { useMutation } from "@tanstack/react-query";
import { motion } from "framer-motion";
import { AlertCircle, ArrowLeft } from "lucide-react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { signIn } from "next-auth/react";
import { useEffect, useId, useRef, useState } from "react";
import { toast } from "sonner";
import { Icon } from "@/components/app-ui/icon";
import {
	EntryHeading,
	EntryLegal,
	entryBackClass,
	entryCardClass,
	entryFade,
	nextQuery,
} from "../entry-ui";
import { getSafeNextPath } from "../safe-next";

const RESEND_COOLDOWN_MS = 30000;
const EMPTY_CODE = ["", "", "", "", "", ""];
const INVALID_CODE =
	"That code didn't work. Check the latest email and try again.";

export function VerifyOTPForm({
	email,
	next,
	lastSent,
	emailDeliveryConfigured = true,
}: {
	email: string;
	next?: string;
	lastSent?: string;
	emailDeliveryConfigured?: boolean;
}) {
	const [code, setCode] = useState(EMPTY_CODE);
	const [error, setError] = useState<string | null>(null);
	const [lastResendTime, setLastResendTime] = useState<number | null>(() => {
		const sent = lastSent ? Number(lastSent) : Number.NaN;
		return Number.isFinite(sent) ? sent : null;
	});
	// Null until mount, so the server and the first client render agree.
	const [now, setNow] = useState<number | null>(null);
	const [resendReady, setResendReady] = useState(false);
	const inputRefs = useRef<(HTMLInputElement | null)[]>([]);
	const router = useRouter();
	const errorId = useId();

	useEffect(() => {
		inputRefs.current[0]?.focus();
	}, []);

	const cooldownSeconds =
		lastResendTime === null
			? 0
			: now === null
				? Math.ceil(RESEND_COOLDOWN_MS / 1000)
				: Math.max(
						0,
						Math.ceil((lastResendTime + RESEND_COOLDOWN_MS - now) / 1000),
					);
	const coolingDown = cooldownSeconds > 0;

	useEffect(() => {
		setNow(Date.now());
		if (lastResendTime === null) return;
		if (Date.now() - lastResendTime >= RESEND_COOLDOWN_MS) return;
		const timer = window.setInterval(() => {
			const current = Date.now();
			setNow(current);
			if (current - lastResendTime >= RESEND_COOLDOWN_MS) {
				window.clearInterval(timer);
				setResendReady(true);
			}
		}, 1000);
		return () => window.clearInterval(timer);
	}, [lastResendTime]);

	const normalizedEmail = email.toLowerCase();
	const getNextPath = () =>
		next ? getSafeNextPath(next, window.location.origin) : "/dashboard";

	const handleVerify = useMutation({
		mutationFn: async (pastedCode?: string) => {
			const otpCode = pastedCode ?? code.join("");
			if (otpCode.length !== 6) throw "Enter all 6 digits.";
			const nextPath = getNextPath();

			await fetch(
				`/api/auth/callback/email?email=${encodeURIComponent(normalizedEmail)}&token=${encodeURIComponent(otpCode)}&callbackUrl=${encodeURIComponent(nextPath)}`,
			);

			const sessionRes = await fetch("/api/auth/session");
			const session = await sessionRes.json();
			if (!session?.user) {
				setCode(EMPTY_CODE);
				inputRefs.current[0]?.focus();
				throw INVALID_CODE;
			}
		},
		onSuccess: async () => {
			const nextPath = getNextPath();
			router.refresh();
			router.replace(nextPath);
		},
		onError: (e) => {
			setError(typeof e === "string" ? e : "Something went wrong. Try again.");
		},
	});

	const handleChange = (index: number, value: string) => {
		if (error) setError(null);
		if (value.length > 1) {
			const pastedCode = value.slice(0, 6).split("");
			const newCode = [...code];
			pastedCode.forEach((digit, i) => {
				if (index + i < 6) {
					newCode[index + i] = digit;
				}
			});
			setCode(newCode);

			const nextEmptyIndex = newCode.indexOf("");
			if (nextEmptyIndex !== -1) {
				inputRefs.current[nextEmptyIndex]?.focus();
			} else {
				inputRefs.current[5]?.focus();
			}

			if (newCode.every((d) => d)) handleVerify.mutate(newCode.join(""));
		} else {
			const newCode = [...code];
			newCode[index] = value;
			setCode(newCode);

			if (value && index < 5) {
				inputRefs.current[index + 1]?.focus();
			}

			if (value && newCode.every((d) => d)) {
				handleVerify.mutate(newCode.join(""));
			}
		}
	};

	const handleKeyDown = (
		index: number,
		e: React.KeyboardEvent<HTMLInputElement>,
	) => {
		if (e.key === "Backspace" && !code[index] && index > 0) {
			inputRefs.current[index - 1]?.focus();
		}
	};

	const handleResend = useMutation({
		mutationFn: async () => {
			const result = await signIn("email", {
				email: normalizedEmail,
				redirect: false,
			});

			if (result?.error) {
				throw "Couldn't send a new code. Wait a moment and try again.";
			}
		},
		onSuccess: () => {
			toast.success(
				emailDeliveryConfigured
					? "A new code has been sent to your email!"
					: "A new code was printed to the server logs",
			);
			setError(null);
			setCode(EMPTY_CODE);
			inputRefs.current[0]?.focus();
			setResendReady(false);
			setLastResendTime(Date.now());
		},
		onError: (e) => {
			toast.error(
				typeof e === "string" ? e : "Something went wrong. Try again.",
			);
		},
	});

	const isVerifying = handleVerify.isPending || handleVerify.isSuccess;

	return (
		<motion.div
			initial={{ opacity: 0 }}
			animate={{ opacity: 1 }}
			transition={entryFade}
			className={entryCardClass}
		>
			<Link
				href={`/login${nextQuery(next)}`}
				className={`hit ${entryBackClass}`}
			>
				<Icon icon={ArrowLeft} />
				Back
			</Link>

			<Link className="flex mx-auto rounded-lg size-fit focus-ring" href="/">
				<LogoBadge className="size-10" />
			</Link>

			{emailDeliveryConfigured ? (
				<EntryHeading title="Enter verification code">
					We sent a 6-digit code to{" "}
					<span className="font-medium break-all text-fg-1">
						{normalizedEmail}
					</span>
				</EntryHeading>
			) : (
				<EntryHeading title="Enter verification code">
					Email (Resend) is not configured on this server. The 6-digit code for{" "}
					{normalizedEmail} was printed to the server logs. Ask your
					administrator, or set RESEND_API_KEY and RESEND_FROM_DOMAIN.
				</EntryHeading>
			)}

			<div className="mt-7">
				<fieldset
					aria-label="Verification code"
					className="min-w-0 flex gap-2 justify-between"
				>
					{code.map((digit, index) => (
						<input
							key={index.toString()}
							ref={(el) => {
								inputRefs.current[index] = el;
							}}
							type="text"
							inputMode="numeric"
							pattern="[0-9]*"
							// The first box takes a whole code so OS one-time-code
							// autofill is not truncated; handleChange spreads it.
							autoComplete={index === 0 ? "one-time-code" : "off"}
							maxLength={index === 0 ? 6 : 1}
							aria-label={`Digit ${index + 1} of 6`}
							aria-invalid={error ? true : undefined}
							aria-describedby={error ? errorId : undefined}
							value={digit}
							onChange={(e) =>
								handleChange(index, e.target.value.replace(/\D/g, ""))
							}
							onKeyDown={(e) => handleKeyDown(index, e)}
							onPaste={(e) => {
								e.preventDefault();
								const pastedData = e.clipboardData
									.getData("text")
									.replace(/\D/g, "");
								handleChange(0, pastedData);
							}}
							className={`h-12 w-0 min-w-0 flex-1 rounded-lg border bg-app-surface text-center text-title font-medium tabular-nums text-fg-1 outline-none transition-[border-color,box-shadow] duration-150 ease-snap focus:border-app-accent focus:shadow-[0_0_0_3px_var(--app-accent-soft)] disabled:bg-app-sunken disabled:text-fg-3 ${
								error ? "border-app-danger-line" : "border-app-line-strong"
							}`}
							disabled={isVerifying}
						/>
					))}
				</fieldset>
				{error && (
					<p
						id={errorId}
						role="alert"
						className="flex gap-1.5 items-center mt-2 text-caption text-app-danger-text"
					>
						<Icon icon={AlertCircle} size={14} className="shrink-0" />
						{error}
					</p>
				)}
			</div>

			<Button
				variant="primary"
				size="lg"
				className="mt-5 w-full"
				spinner={isVerifying}
				onClick={() => handleVerify.mutate(code.join(""))}
				disabled={code.some((digit) => !digit) || isVerifying}
			>
				{isVerifying ? "Verifying…" : "Verify"}
			</Button>

			<div className="flex justify-center mt-4">
				<button
					type="button"
					onClick={() => handleResend.mutate()}
					disabled={handleResend.isPending || coolingDown}
					className={`hit rounded-sm text-ui focus-ring transition-colors duration-150 ease-snap ${
						coolingDown
							? "text-fg-3 tabular-nums"
							: "text-fg-2 underline-offset-2 hover:text-fg-1 hover:underline"
					}`}
				>
					{handleResend.isPending
						? "Sending…"
						: coolingDown
							? `Resend code in ${cooldownSeconds}s`
							: "Resend code"}
				</button>
				<span className="sr-only" aria-live="polite">
					{resendReady ? "You can resend the code now." : ""}
				</span>
			</div>

			<EntryLegal className="mt-6" />
		</motion.div>
	);
}
