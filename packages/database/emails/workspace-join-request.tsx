import { CAP_LOGO_URL } from "@cap/utils";
import {
	Body,
	Container,
	Head,
	Heading,
	Html,
	Img,
	Link,
	Preview,
	Section,
	Tailwind,
	Text,
} from "@react-email/components";
import Footer from "./components/Footer";

export function WorkspaceJoinRequest({
	email = "",
	url = "",
	organizationName = "",
	requesterName = "",
	requesterEmail = "",
}: {
	email: string;
	url: string;
	organizationName: string;
	requesterName: string;
	requesterEmail: string;
}) {
	const who = requesterName || requesterEmail;
	return (
		<Html>
			<Head />
			<Preview>
				{who} asked to join {organizationName} on Cap
			</Preview>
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
						<Heading className="mx-0 my-7 p-0 text-center text-xl font-semibold text-black">
							{who} asked to join {organizationName}
						</Heading>
						<Text className="text-sm leading-6 text-black">
							{requesterName ? `${requesterName} (${requesterEmail})` : who}{" "}
							found {organizationName} on Cap with their verified work email and
							asked to join.
						</Text>
						<Text className="text-sm leading-6 text-black">
							They join as a member without a Pro seat. You can approve or
							decline the request in your workspace settings.
						</Text>
						<Section className="my-8 text-center">
							<Link
								className="rounded-full bg-black px-6 py-3 text-center text-[12px] font-semibold text-white no-underline"
								href={url}
							>
								Review request
							</Link>
						</Section>
						<Footer email={email} />
					</Container>
				</Body>
			</Tailwind>
		</Html>
	);
}
