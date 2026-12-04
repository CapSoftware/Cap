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

export const checkoutRecoverySubject = "Your Cap Pro upgrade";

export const checkoutRecoveryChoice = (
	plan: "monthly" | "yearly",
	seats: number,
) => (seats > 1 ? `the ${plan} plan for ${seats} seats` : `the ${plan} plan`);

export function CheckoutRecovery({
	email = "",
	firstName = null,
	plan = "monthly",
	seats = 1,
	checkoutUrl = "",
	unsubscribeUrl = "",
}: {
	email: string;
	firstName?: string | null;
	plan: "monthly" | "yearly";
	seats: number;
	checkoutUrl: string;
	unsubscribeUrl: string;
}) {
	const choice = checkoutRecoveryChoice(plan, seats);
	return (
		<Html>
			<Head />
			<Preview>{`You picked ${choice}. It's one click away.`}</Preview>
			<Tailwind>
				<Body className="mx-auto my-auto bg-white font-sans">
					<Container className="mx-auto my-10 max-w-[500px] px-6 py-5">
						<Text className="text-sm leading-6 text-black">
							{firstName ? `Hey ${firstName},` : "Hey,"}
						</Text>
						<Text className="text-sm leading-6 text-black">
							I saw you started upgrading to Cap Pro but didn't get to the end.
							You picked {choice}, and the button below takes you straight back
							to it.
						</Text>
						<Section className="my-6">
							<Link
								className="rounded-full bg-black px-6 py-3 text-center text-[12px] font-semibold text-white no-underline"
								href={checkoutUrl}
							>
								Finish upgrading
							</Link>
						</Section>
						<Text className="text-sm leading-6 text-black">
							If something got in the way or you have a question about Pro, just
							reply to this email. It comes straight to me.
						</Text>
						<Text className="text-sm leading-6 text-black">
							Cheers,
							<br />
							Richie
						</Text>
						<Footer email={email} marketing unsubscribeUrl={unsubscribeUrl} />
					</Container>
				</Body>
			</Tailwind>
		</Html>
	);
}
