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

export function ProGift({
	email = "",
	yearly = true,
	links = [],
}: {
	email: string;
	yearly: boolean;
	links: string[];
}) {
	const single = links.length === 1;
	const length = yearly ? "a year" : "a month";
	const title = single ? "Your Cap Pro gift is ready" : "Your gifts are ready";

	return (
		<Html>
			<Head />
			<Preview>
				{single
					? "Send the link inside to the person it's for."
					: "Send one of the links inside to each person."}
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
							{title}
						</Heading>
						<Text className="text-sm leading-6 text-black">
							{single
								? `Send this link to the person it's for. They sign in to Cap and get ${length} of Cap Pro.`
								: `Each link is one gift. Send one to each person. They sign in to Cap and get ${length} of Cap Pro.`}
						</Text>
						<Section className="my-6">
							{links.map((link) => (
								<Text
									key={link}
									className="m-0 mb-3 break-all rounded-md bg-gray-100 p-3 text-sm leading-6 text-black"
								>
									<Link href={link}>{link}</Link>
								</Text>
							))}
						</Section>
						<Text className="text-sm leading-6 text-black">
							A link works once, and anyone who has it can claim it, so send it
							only to the person it's for. You paid once, and nothing renews.
						</Text>
						<Footer email={email} />
					</Container>
				</Body>
			</Tailwind>
		</Html>
	);
}
