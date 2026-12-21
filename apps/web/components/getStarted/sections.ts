/**
 * Single source of truth for the Get-Started page's section list.
 * Both the page and the OnThisPage anchor index iterate this array
 * so they stay in lockstep.
 */
import { GsSection } from './Section';

export const SECTIONS: GsSection[] = [
  { id: 'availability', number: '01', title: 'Availability' },
  { id: 'what-is', number: '02', title: 'What is GlassWork?' },
  { id: 'how-it-runs', number: '03', title: 'How GlassWork runs your tasks' },
  { id: 'get-started', number: '04', title: 'Get started' },
  { id: 'during-a-task', number: '05', title: 'What to expect during a task' },
  { id: 'connectors', number: '06', title: 'Trusted sources and connectors' },
  { id: 'approvals', number: '07', title: 'Approvals and the 10-second undo' },
  { id: 'verification', number: '08', title: 'Verification, screenshots, and the run trace' },
  { id: 'model-access', number: '09', title: 'Model access choices' },
  { id: 'run-history', number: '10', title: 'Run history and feedback' },
  { id: 'skills', number: '11', title: 'Skills and saved playbooks' },
  { id: 'limitations', number: '12', title: 'Current limitations' },
  { id: 'troubleshooting', number: '13', title: 'Troubleshooting' },
];
