import type { Metadata } from "next";
import { GeneralPage } from "./GeneralPage";

export const metadata: Metadata = {
	title: "Organization settings | Cap",
};

export default function OrganizationPage() {
	return <GeneralPage />;
}
