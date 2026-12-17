import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogTitle,
	Input,
	LogoBadge,
} from "@cap/ui";
import { ArrowLeft, Mail } from "lucide-react";
import Image from "next/image";
import Link from "next/link";
import { useParams } from "next/navigation";
import { signIn } from "next-auth/react";
import { useId, useState } from "react";
import { trackEvent } from "@/app/utils/analytics";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { usePublicEnv } from "@/utils/public-env";
import OtpForm from "./OtpForm";

export type AuthOverlayReason = "comment" | "react";

export interface AuthOverlayProps {
	isOpen: boolean;
	onClose: () => void;
	/** What the viewer was trying to do when they hit the wall. */
	reason?: AuthOverlayReason;
	/** Replaces the first step's lede. */
	subtitle?: string;
}

const TITLES: Record<AuthOverlayReason, string> = {
	comment: "Sign in to comment",
	react: "Sign in to react",
};

const EMPTY_CODE = ["", "", "", "", "", ""];

export const AuthOverlay: React.FC<AuthOverlayProps> = ({
	isOpen,
	onClose,
	reason = "comment",
	subtitle,
}) => {
	const [email, setEmail] = useState("");
	const [loading, setLoading] = useState(false);
	const [step, setStep] = useState(1);
	const [code, setCode] = useState(EMPTY_CODE);
	const [lastResendTime, setLastResendTime] = useState<number | null>(null);

	const emailId = useId();

	const startOver = () => {
		setEmail("");
		setLoading(false);
		setStep(1);
		setCode(EMPTY_CODE);
		setLastResendTime(null);
	};

	return (
		<Dialog open={isOpen} onOpenChange={onClose}>
			<DialogContent className="p-6 sm:max-w-[400px]">
				{step === 2 && (
					<button
						type="button"
						onClick={startOver}
						className="absolute top-3 left-3 z-10 inline-flex h-8 items-center gap-1.5 rounded-full px-3 text-caption text-fg-2 transition-colors duration-150 ease-snap hover:bg-app-hover hover:text-fg-1 focus-ring max-sm:h-10"
					>
						<Icon icon={ArrowLeft} size={14} />
						Back
					</button>
				)}
				<div className="flex flex-col gap-6">
					<div className="flex flex-col items-center gap-3 text-center">
						<LogoBadge className="size-7" />
						<div className="flex flex-col gap-1">
							<DialogTitle className="text-title text-fg-1">
								{step === 1 ? TITLES[reason] : "Check your email"}
							</DialogTitle>
							<DialogDescription className="p-0 text-body text-fg-2">
								{step === 1 ? (
									(subtitle ?? "Your name shows next to it.")
								) : (
									<>
										Enter the code we sent to{" "}
										<span className="font-medium text-fg-1 break-all">
											{email}
										</span>{" "}
										{reason === "react"
											? "to post your reaction."
											: "to sign in and write a comment."}
									</>
								)}
							</DialogDescription>
						</div>
					</div>

					<div className="flex flex-col gap-6">
						{step === 1 ? (
							<StepOne
								email={email}
								setEmail={setEmail}
								loading={loading}
								setLoading={setLoading}
								setStep={setStep}
								setLastResendTime={setLastResendTime}
								emailId={emailId}
							/>
						) : (
							<OtpForm
								email={email}
								code={code}
								setCode={setCode}
								onClose={onClose}
								step={step}
								lastResendTime={lastResendTime}
								setLastResendTime={setLastResendTime}
							/>
						)}
						<p className="text-center text-caption text-fg-2">
							By continuing, you agree to Cap's{" "}
							<Link
								href="/terms"
								target="_blank"
								className="text-fg-1 underline underline-offset-2 transition-colors duration-150 hover:text-fg-2 focus-ring rounded-sm"
							>
								Terms of Service
							</Link>{" "}
							and{" "}
							<Link
								href="/privacy"
								target="_blank"
								className="text-fg-1 underline underline-offset-2 transition-colors duration-150 hover:text-fg-2 focus-ring rounded-sm"
							>
								Privacy Policy
							</Link>
							.
						</p>
					</div>
				</div>
			</DialogContent>
		</Dialog>
	);
};

const StepOne = ({
	email,
	setEmail,
	loading,
	setLoading,
	setStep,
	setLastResendTime,
	emailId,
}: {
	email: string;
	setEmail: (email: string) => void;
	loading: boolean;
	setLoading: (loading: boolean) => void;
	setStep: (step: number) => void;
	setLastResendTime: (time: number | null) => void;
	emailId: string;
}) => {
	const rawVideoId = useParams().videoId;
	const videoId = Array.isArray(rawVideoId) ? rawVideoId[0] : rawVideoId;
	const publicEnv = usePublicEnv();
	const [error, setError] = useState<string | null>(null);
	const errorId = useId();

	const handleGoogleSignIn = () => {
		trackEvent("auth_started", {
			method: "google",
			is_signup: false,
			auth_surface: "share_overlay",
			video_id: videoId,
		});
		setLoading(true);
		signIn("google", {
			redirect: false,
			callbackUrl: `${window.location.origin}/s/${videoId}`,
		});
	};

	const sendFailed = () => {
		setLoading(false);
		setError("We couldn't send the code. Try again.");
	};

	return (
		<form
			onSubmit={async (e) => {
				e.preventDefault();
				if (!email) return;

				setLoading(true);
				setError(null);
				const normalizedEmail = email.trim().toLowerCase();
				trackEvent("auth_started", {
					method: "email",
					is_signup: false,
					auth_surface: "share_overlay",
					video_id: videoId,
				});
				signIn("email", {
					email: normalizedEmail,
					redirect: false,
				})
					.then((res) => {
						if (res?.ok && !res?.error) {
							setLoading(false);
							setStep(2);
							setLastResendTime(Date.now());
							trackEvent("auth_email_sent", {
								method: "email",
								is_signup: false,
								auth_surface: "share_overlay",
								email_domain: normalizedEmail.split("@").at(1),
								video_id: videoId,
							});
						} else {
							sendFailed();
						}
					})
					.catch(sendFailed);
			}}
			className="flex flex-col gap-3"
		>
			<div className="flex flex-col gap-1.5">
				<label
					htmlFor={emailId}
					className="block text-ui font-medium text-fg-1"
				>
					Email
				</label>
				<Input
					id={emailId}
					name="email"
					autoFocus
					type="email"
					placeholder="you@company.com"
					autoComplete="email"
					required
					value={email}
					disabled={loading}
					aria-invalid={error ? true : undefined}
					aria-describedby={error ? errorId : undefined}
					onChange={(e) => {
						setEmail(e.target.value.toLowerCase());
						if (error) setError(null);
					}}
				/>
				{error && (
					<p
						id={errorId}
						role="alert"
						className="text-caption text-app-danger-text"
					>
						{error}
					</p>
				)}
			</div>
			<AppButton
				type="submit"
				variant="primary"
				size="lg"
				className="w-full"
				disabled={loading}
			>
				<Icon icon={Mail} size={16} />
				{loading ? "Sending code…" : "Continue with email"}
			</AppButton>
			{publicEnv.googleAuthAvailable && (
				<>
					<div className="flex gap-3 items-center" aria-hidden>
						<span className="flex-1 h-px bg-app-line" />
						<span className="text-caption text-fg-2">or</span>
						<span className="flex-1 h-px bg-app-line" />
					</div>
					<AppButton
						variant="secondary"
						size="lg"
						className="w-full"
						onClick={handleGoogleSignIn}
						disabled={loading}
					>
						<Image src="/google.svg" alt="" width={16} height={16} />
						Continue with Google
					</AppButton>
				</>
			)}
		</form>
	);
};
