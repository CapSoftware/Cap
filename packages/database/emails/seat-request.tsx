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

function joinNames(names: string[]) {
	if (names.length <= 1) return names[0] ?? "";
	return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
}

export function SeatRequest({
	email = "",
	url = "",
	adminFirstName = "",
	organizationName = "",
	requesterName = "",
	requesterEmail = "",
	othersWaiting = [],
}: {
	email: string;
	url: string;
	adminFirstName: string;
	organizationName: string;
	requesterName: string;
	requesterEmail: string;
	othersWaiting?: string[];
}) {
	const who = requesterName
		? `${requesterName} (${requesterEmail})`
		: requesterEmail;
	return (
		<Html>
			<Head />
			<Preview>
				{requesterName || requesterEmail} asked for a Cap Pro seat in{" "}
				{organizationName}
			</Preview>
			<Tailwind>
				<Body className="mx-auto my-auto bg-white font-sans">
					<Container className="mx-auto my-10 max-w-[500px] px-6 py-5">
						<Text className="text-sm leading-6 text-black">
							{adminFirstName ? `Hey ${adminFirstName},` : "Hey,"}
						</Text>
						<Text className="text-sm leading-6 text-black">
							{who} asked for a Cap Pro seat in {organizationName}.
							{othersWaiting.length > 0
								? ` ${joinNames(othersWaiting)} ${othersWaiting.length === 1 ? "is" : "are"} waiting too.`
								: ""}
						</Text>
						<Text className="text-sm leading-6 text-black">
							You can approve it in one click from your workspace settings. If
							you have a spare seat they get it straight away. If not, you'll
							see the price before anything is added.
						</Text>
						<Section className="my-6">
							<Link
								className="rounded-full bg-black px-6 py-3 text-center text-[12px] font-semibold text-white no-underline"
								href={url}
							>
								Review request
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
