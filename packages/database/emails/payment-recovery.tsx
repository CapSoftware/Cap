import {
	Body,
	Container,
	Head,
	Html,
	Link,
	Preview,
	Section,
	Tailwind,
	Text,
} from "@react-email/components";
import Footer from "./components/Footer";

export type PaymentRecoveryEmailStep = "first" | "reminder" | "final";

const COPY: Record<
	PaymentRecoveryEmailStep,
	{ subject: string; preview: string; paragraphs: string[] }
> = {
	first: {
		subject: "Your Cap payment didn't go through",
		preview: "Your Pro is still on. Updating your card takes a few seconds.",
		paragraphs: [
			"Your latest Cap Pro payment didn't go through. It's usually an expired card or the bank being careful, so nothing to worry about.",
			"Your Pro features are still on. You can update your card in one click below and we'll take care of the rest.",
		],
	},
	reminder: {
		subject: "Quick nudge about your Cap card",
		preview: "We still couldn't charge your card for Cap Pro.",
		paragraphs: [
			"Just a quick nudge. We still haven't been able to charge your card for Cap Pro, and we'll keep trying for a little longer.",
			"Updating your card takes a few seconds and keeps everything running exactly as it is.",
		],
	},
	final: {
		subject: "Your Cap Pro ends tomorrow",
		preview: "Update your card today to keep Cap Pro.",
		paragraphs: [
			"We've tried your card a few times now and it still isn't going through, so your Cap Pro ends tomorrow.",
			"If you'd like to keep it, updating your card below sorts it straight away. If you meant to move on, that's completely fine and thanks for using Cap :)",
		],
	},
};

export const paymentRecoverySubject = (step: PaymentRecoveryEmailStep) =>
	COPY[step].subject;

export function PaymentRecovery({
	email = "",
	firstName = "",
	updateCardUrl = "",
	step = "first",
}: {
	email: string;
	firstName?: string;
	updateCardUrl: string;
	step: PaymentRecoveryEmailStep;
}) {
	const copy = COPY[step];
	return (
		<Html>
			<Head />
			<Preview>{copy.preview}</Preview>
			<Tailwind>
				<Body className="mx-auto my-auto bg-white font-sans">
					<Container className="mx-auto my-10 max-w-[500px] px-6 py-5">
						<Text className="text-sm leading-6 text-black">
							{firstName ? `Hey ${firstName},` : "Hey,"}
						</Text>
						{copy.paragraphs.map((paragraph) => (
							<Text key={paragraph} className="text-sm leading-6 text-black">
								{paragraph}
							</Text>
						))}
						<Section className="my-6">
							<Link
								className="rounded-full bg-black px-6 py-3 text-center text-[12px] font-semibold text-white no-underline"
								href={updateCardUrl}
							>
								Update card
							</Link>
						</Section>
						<Text className="text-sm leading-6 text-black">
							Cheers,
							<br />
							Richie
						</Text>
						<Footer email={email} />
					</Container>
				</Body>
			</Tailwind>
		</Html>
	);
}
