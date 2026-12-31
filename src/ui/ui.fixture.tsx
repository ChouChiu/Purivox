import { mount } from "nsh";
import { Window } from "nsh/desktop";
import { Gallery } from "./Gallery";

mount(() => (
	<Window id="gallery">
		<Gallery />
	</Window>
));
