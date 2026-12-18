import { Button } from "@cap/ui";
import { useMutation } from "@tanstack/react-query";
import { AlertCircle } from "lucide-react";
import { useRouter } from "next/navigation";
import { signIn } from "next-auth/react";
import { useEffect, useId, useRef, useState } from "react";
import { toast } from "sonner";
import { Icon } from "@/components/app-ui/icon";

const RESEND_WAIT_MS = 30_000;
const EMPTY_CODE = ["", "", "", "", "", ""];
const INVALID_CODE =
	"That code didn't work. Check the latest email and try again.";

const OtpForm = ({
	email,
	step,
	onClose,
	code,
	setCode,
	lastResendTime,
	setLastResendTime,
}: {
	email: string;
	step: number;
	onClose: () => void;
	code: string[];
	setCode: (code: string[]) => void;
	lastResendTime: number | null;
	setLastResendTime: (time: number | null) => void;
}) => {
	const inputRefs = useRef<(HTMLInputElement | null)[]>([]);
	const router = useRouter();
	const [error, setError] = useState<string | null>(null);
	const errorId = useId();
	// Null until the effect runs, so the countdown starts from a real clock.
	const [now, setNow] = useState<number | null>(null);
	const [resendReady, setResendReady] = useState(false);

	useEffect(() => {
		setNow(Date.now());
		if (lastResendTime === null) return;
		if (Date.now() - lastResendTime >= RESEND_WAIT_MS) return;
		const interval = window.setInterval(() => {
			const current = Date.now();
			setNow(current);
			if (current - lastResendTime >= RESEND_WAIT_MS) {
				window.clearInterval(interval);
				setResendReady(true);
			}
		}, 1000);
		return () => window.clearInterval(interval);
	}, [lastResendTime]);

	const resendSecondsLeft =
		lastResendTime === null
			? 0
			: now === null
				? Math.ceil(RESEND_WAIT_MS / 1000)
				: Math.max(
						0,
						Math.ceil((lastResendTime + RESEND_WAIT_MS - now) / 1000),
					);
	const coolingDown = resendSecondsLeft > 0;

	useEffect(() => {
		if (step === 2) {
			inputRefs.current[0]?.focus();
		}
	}, [step]);

	const handleOTPChange = (index: number, value: string) => {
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

			if (value && newCode.every(Boolean)) {
				handleVerify.mutate(newCode.join(""));
			}
		}
	};

	const handleOTPKeyDown = (
		index: number,
		e: React.KeyboardEvent<HTMLInputElement>,
	) => {
		if (e.key === "Backspace" && !code[index] && index > 0) {
			inputRefs.current[index - 1]?.focus();
		}
	};

	const normalizedEmail = email.toLowerCase();

	const handleVerify = useMutation({
		mutationFn: async (pastedCode?: string) => {
			const otpCode = pastedCode ?? code.join("");
			if (otpCode.length !== 6) throw "Enter all 6 digits.";

			await fetch(
				`/api/auth/callback/email?email=${encodeURIComponent(normalizedEmail)}&token=${encodeURIComponent(otpCode)}&callbackUrl=${encodeURIComponent("/dashboard")}`,
			);

			const sessionRes = await fetch("/api/auth/session");
			const session = await sessionRes.json();
			if (!session?.user) {
				setCode(EMPTY_CODE);
				inputRefs.current[0]?.focus();
				throw INVALID_CODE;
			}
		},
		onSuccess: () => {
			router.refresh();
			toast.success("Signed in");
			onClose();
		},
		onError: (e) => {
			if (typeof e === "string") {
				setError(e);
			} else {
				toast.error("Couldn't reach Cap. Try again.");
			}
		},
	});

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
			toast.success("New code sent");
			setError(null);
			setCode(EMPTY_CODE);
			inputRefs.current[0]?.focus();
			setResendReady(false);
			setLastResendTime(Date.now());
		},
		onError: (e) => {
			if (typeof e === "string") {
				toast.error(e);
			} else {
				toast.error("Couldn't reach Cap. Try again.");
			}
		},
	});

	const isVerifying = handleVerify.isPending || handleVerify.isSuccess;

	return (
		<div className="space-y-4">
			<div>
				<fieldset
					aria-label="Verification code"
					className="flex flex-1 gap-2 justify-between min-w-0"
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
							aria-label={`Digit ${index + 1} of 6`}
							aria-invalid={error ? true : undefined}
							aria-describedby={error ? errorId : undefined}
							// The first box takes the whole code from one-time-code
							// autofill; handleOTPChange spreads it across the boxes.
							autoComplete={index === 0 ? "one-time-code" : "off"}
							maxLength={index === 0 ? 6 : 1}
							value={digit}
							onChange={(e) =>
								handleOTPChange(index, e.target.value.replace(/\D/g, ""))
							}
							onKeyDown={(e) => handleOTPKeyDown(index, e)}
							onPaste={(e) => {
								e.preventDefault();
								const pastedData = e.clipboardData
									.getData("text")
									.replace(/\D/g, "");
								handleOTPChange(0, pastedData);
							}}
							className={`flex-1 min-w-0 h-12 text-center rounded-lg border transition-colors duration-150 bg-app-sunken text-title-sm tabular-nums text-fg-1 focus-ring disabled:opacity-60 ${
								error ? "border-app-danger-line" : "border-app-line"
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
				variant="dark"
				className="w-full"
				spinner={isVerifying}
				onClick={() => {
					handleVerify.mutate(code.join(""));
				}}
				disabled={code.some((digit) => !digit) || isVerifying}
			>
				{isVerifying ? "Verifying…" : "Verify"}
			</Button>

			<div className="flex justify-center">
				<button
					type="button"
					onClick={() => {
						handleResend.mutate(undefined);
					}}
					disabled={handleResend.isPending || coolingDown}
					className={`inline-flex items-center px-2 h-8 rounded-md transition-colors duration-150 text-ui focus-ring max-sm:h-10 ${
						coolingDown
							? "text-fg-3 tabular-nums"
							: "text-fg-2 underline-offset-2 hover:text-fg-1 hover:underline"
					}`}
				>
					{handleResend.isPending
						? "Sending…"
						: coolingDown
							? `Resend code in ${resendSecondsLeft}s`
							: "Resend code"}
				</button>
				<span className="sr-only" aria-live="polite">
					{resendReady ? "You can resend the code now." : ""}
				</span>
			</div>
		</div>
	);
};

export default OtpForm;
