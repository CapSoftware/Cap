"use client";

import { Button, LogoBadge } from "@cap/ui";
import { faArrowLeft } from "@fortawesome/free-solid-svg-icons/faArrowLeft";
import { useMutation } from "@tanstack/react-query";
import { motion } from "framer-motion";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { signIn } from "next-auth/react";
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { FontAwesomeIcon } from "@/components/FontAwesomeIcon";
import { getSafeNextPath } from "../safe-next";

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
	const [code, setCode] = useState(["", "", "", "", "", ""]);
	const [lastResendTime, setLastResendTime] = useState<number | null>(
		lastSent ? parseInt(lastSent, 10) : null,
	);
	const inputRefs = useRef<(HTMLInputElement | null)[]>([]);
	const [refocusCode, setRefocusCode] = useState(false);
	const router = useRouter();

	useEffect(() => {
		inputRefs.current[0]?.focus();
	}, []);

	const handleChange = (index: number, value: string) => {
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

	const normalizedEmail = email.toLowerCase();
	const getNextPath = () =>
		next ? getSafeNextPath(next, window.location.origin) : "/dashboard";

	const handleVerify = useMutation({
		mutationFn: async (pastedCode?: string) => {
			const otpCode = pastedCode ?? code.join("");
			if (otpCode.length !== 6) throw "Please enter a complete 6-digit code";
			const nextPath = getNextPath();

			const verification = await fetch(
				`/api/auth/callback/email?email=${encodeURIComponent(normalizedEmail)}&token=${encodeURIComponent(otpCode)}&callbackUrl=${encodeURIComponent(nextPath)}`,
				{ headers: { accept: "application/json" } },
			);
			if (verification.status === 429) {
				throw "Too many sign-in attempts. Try the same code in a few minutes. If it expires, request a new one.";
			}

			const sessionRes = await fetch("/api/auth/session");
			const session = await sessionRes.json();
			if (!session?.user) {
				setCode(["", "", "", "", "", ""]);
				setRefocusCode(true);
				throw "Invalid code. Please try again.";
			}
		},
		onSuccess: async () => {
			const nextPath = getNextPath();
			router.refresh();
			router.replace(nextPath);
		},
		onError: (e) => {
			if (typeof e === "string") {
				toast.error(e);
			} else {
				toast.error("An error occurred. Please try again.");
			}
		},
	});

	// The inputs are disabled until the failed attempt settles, and a
	// disabled input cannot take focus. Focus the cleared boxes only if the
	// user has not moved to another control meanwhile.
	useEffect(() => {
		if (!refocusCode || handleVerify.isPending) return;
		setRefocusCode(false);
		const active = document.activeElement;
		if (
			active &&
			active !== document.body &&
			!inputRefs.current.some((input) => input === active)
		)
			return;
		inputRefs.current[0]?.focus();
	}, [refocusCode, handleVerify.isPending]);

	const handleResend = useMutation({
		mutationFn: async () => {
			// Check client-side rate limiting
			if (lastResendTime) {
				const timeSinceLastRequest = Date.now() - lastResendTime;
				const waitTime = 30000; // 30 seconds
				if (timeSinceLastRequest < waitTime) {
					const remainingSeconds = Math.ceil(
						(waitTime - timeSinceLastRequest) / 1000,
					);

					throw `Please wait ${remainingSeconds} seconds before requesting a new code`;
				}
			}

			const result = await signIn("email", {
				email: normalizedEmail,
				redirect: false,
			});

			if (result?.error === "EmailRateLimited") {
				throw "Too many requests. Wait up to 10 minutes before requesting another code.";
			}
			if (result?.error) {
				// NextAuth returns generic "EmailSignin" error for all email errors
				throw "Please wait 30 seconds before requesting a new code";
			}
		},
		onSuccess: () => {
			toast.success(
				emailDeliveryConfigured
					? "A new code has been sent to your email!"
					: "A new code was printed to the server logs",
			);
			setCode(["", "", "", "", "", ""]);
			inputRefs.current[0]?.focus();
			setLastResendTime(Date.now());
		},
		onError: (e) => {
			if (typeof e === "string") {
				toast.error(e);
			} else {
				toast.error("An error occurred. Please try again.");
			}
		},
	});

	const isVerifying = handleVerify.isPending || handleVerify.isSuccess;
	// A repeated `next` arrives as an array; keep the first, as
	// `getSafeNextPath` does.
	const backNext: string | undefined = Array.isArray(next) ? next[0] : next;

	return (
		<motion.div
			initial={{ opacity: 0, y: 20 }}
			animate={{ opacity: 1, y: 0 }}
			className="relative w-[calc(100%-5%)] p-[28px] max-w-[432px] bg-gray-3 border border-gray-5 rounded-2xl"
		>
			<Link
				href={
					backNext ? `/login?next=${encodeURIComponent(backNext)}` : "/login"
				}
				className="absolute top-5 left-5 z-20 flex gap-2 items-center py-1.5 px-3 text-gray-12 bg-transparent border border-gray-4 rounded-full hover:bg-gray-1 transition-colors duration-300"
			>
				<FontAwesomeIcon className="w-2" icon={faArrowLeft} />
				<p className="text-xs">Back</p>
			</Link>

			<Link className="flex mx-auto size-fit" href="/">
				<LogoBadge className="size-12" />
			</Link>

			<div className="flex flex-col justify-center items-center my-7 text-center">
				<h1 className="text-xl font-semibold text-gray-12">
					Enter verification code
				</h1>
				{emailDeliveryConfigured ? (
					<p className="text-sm text-gray-10">
						We sent a 6-digit code to {normalizedEmail}
					</p>
				) : (
					<p className="text-sm text-gray-10">
						Email (Resend) is not configured on this server. The 6-digit code
						for {normalizedEmail} was printed to the server logs. Ask your
						administrator, or set RESEND_API_KEY and RESEND_FROM_DOMAIN.
					</p>
				)}
			</div>

			<div className="flex flex-1 gap-2 justify-between mb-5">
				{code.map((digit, index) => (
					<input
						key={index.toString()}
						ref={(el) => {
							inputRefs.current[index] = el;
						}}
						type="text"
						inputMode="numeric"
						pattern="[0-9]*"
						maxLength={1}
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
						className="flex-1 h-[52px] text-xl font-semibold text-center rounded-lg border transition-all bg-gray-1 border-gray-5 focus:outline-none focus:ring-2 focus:ring-blue-500 focus:border-transparent"
						disabled={handleVerify.isPending || handleVerify.isSuccess}
					/>
				))}
			</div>

			<Button
				variant="primary"
				className="w-full"
				spinner={isVerifying}
				onClick={() => handleVerify.mutate(code.join(""))}
				disabled={code.some((digit) => !digit) || isVerifying}
			>
				{isVerifying ? "Verifying..." : "Verify Code"}
			</Button>

			<div className="mt-4 text-center">
				<button
					type="button"
					onClick={() => handleResend.mutate()}
					disabled={handleResend.isPending}
					className="text-sm underline transition-colors text-gray-10 hover:text-gray-12"
				>
					{handleResend.isPending
						? "Sending..."
						: "Didn't receive the code? Resend"}
				</button>
			</div>

			<p className="mt-6 text-xs text-center text-gray-9">
				By entering your email, you acknowledge that you have both read and
				agree to Cap's{" "}
				<Link
					href="/terms"
					target="_blank"
					className="text-xs font-semibold text-gray-12 hover:text-blue-300"
				>
					Terms of Service
				</Link>{" "}
				and{" "}
				<Link
					href="/privacy"
					target="_blank"
					className="text-xs font-semibold text-gray-12 hover:text-blue-300"
				>
					Privacy Policy
				</Link>
				.
			</p>
		</motion.div>
	);
}
