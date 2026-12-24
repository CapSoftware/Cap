import { CAP_LOGO_URL } from "@cap/utils";
import {
	Body,
	Container,
	Head,
	Html,
	Img,
	Link,
	Preview,
	Section,
	Tailwind,
	Text,
} from "@react-email/components";
import Footer from "./components/Footer";

export function PlanResuming({
	email = "",
	firstName = "",
	resumesOn = "",
	billingUrl = "",
}: {
	email: string;
	firstName?: string;
	resumesOn: string;
	billingUrl: string;
}) {
	return (
		<Html>
			<Head />
			<Preview>Your Cap Pro pause ends on {resumesOn}</Preview>
			<Tailwind>
				<Body className="mx-auto my-auto bg-gray-1 font-sans">
					<Container className="mx-auto my-10 max-w-[500px] rounded border border-solid border-gray-200 px-10 py-5">
						<Section className="mt-8">
							<Img
								src={CAP_LOGO_URL}
								width="40"
								height="40"
								alt="Cap"
								className="mx-auto my-0"
							/>
						</Section>
						<Text className="mt-8 text-sm leading-6 text-black">
							{firstName ? `Hey ${firstName},` : "Hey,"}
						</Text>
						<Text className="text-sm leading-6 text-black">
							Just a heads up that your Cap Pro pause ends on {resumesOn}. From
							then everything picks up where you left off and your card is
							charged as usual.
						</Text>
						<Text className="text-sm leading-6 text-black">
							If you need a bit longer or want to cancel instead, you can change
							it in your{" "}
							<Link href={billingUrl} className="text-black underline">
								billing settings
							</Link>
							. Or just reply here and I'll sort it out.
						</Text>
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
