import { Faq as SharedFaq } from "@/components/pages/HomeTwo/Faq";
import { agentFaqs } from "./content";

export const Faq = () => (
	<SharedFaq
		items={[...agentFaqs]}
		title="Questions about Cap for agents"
		eyebrow={false}
	/>
);
