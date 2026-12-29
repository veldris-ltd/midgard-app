import * as React from 'react';
import { AccountMenu, ModeToggle } from '@midgard/ui-shared';
import { ConsolePage, type ConsolePageProps } from '../app/ConsolePage';

/** A connected screen's frame: the colour mode and the account, and nothing that is not
 *  wired. */
export function LivePage(props: Omit<ConsolePageProps, 'toolbar'>) {
  return <ConsolePage asideWidth={350} {...props} toolbar={<><ModeToggle /><AccountMenu /></>} />;
}
